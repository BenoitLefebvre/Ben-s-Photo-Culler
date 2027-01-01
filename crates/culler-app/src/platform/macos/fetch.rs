//! One request to the internet.

use std::ptr;
use std::sync::Mutex;
use std::thread;

use block2::DynBlock;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_foundation::{
    NSData, NSError, NSHTTPURLResponse, NSMutableURLRequest, NSString, NSURL, NSURLRequest,
    NSURLSession, NSURLSessionConfiguration, NSURLSessionDataDelegate, NSURLSessionDataTask,
    NSURLSessionDelegate, NSURLSessionTask, NSURLSessionTaskDelegate,
};

use crate::update::Answered;

/// In seconds, for all of it.
const TIME_LIMIT: f64 = 10.0;

/// Gets what is at `address`. `answered` is called on another thread, with `None` if
/// that fails, takes too long, is longer than `limit` bytes or is not at
/// GitHub any more.
pub fn fetch(address: &str, limit: usize, answered: Answered) {
    let address = address.to_owned();
    // The first use of the network in a process takes a moment.
    thread::spawn(move || {
        autoreleasepool(|_| match request(&address) {
            Some(request) => start(&request, &configuration(), limit, answered),
            None => answered(None),
        });
    });
}

/// Without what macOS would add about the user.
fn request(address: &str) -> Option<Retained<NSMutableURLRequest>> {
    let url = NSURL::URLWithString(&NSString::from_str(address))?;
    let request = NSMutableURLRequest::requestWithURL(&url);
    for (name, value) in [
        ("User-Agent", "BenPhotoCuller"),
        ("Accept", "application/vnd.github+json"),
        // Else it would be the languages of the user.
        ("Accept-Language", "en"),
    ] {
        let (name, value) = (NSString::from_str(name), NSString::from_str(value));
        request.setValue_forHTTPHeaderField(Some(&value), &name);
    }
    Some(request)
}

/// Keeps nothing on the disk.
fn configuration() -> Retained<NSURLSessionConfiguration> {
    let configuration = NSURLSessionConfiguration::ephemeralSessionConfiguration();
    configuration.setHTTPCookieStorage(None);
    configuration.setHTTPShouldSetCookies(false);
    configuration.setURLCache(None);
    configuration.setURLCredentialStorage(None);
    configuration.setTimeoutIntervalForRequest(TIME_LIMIT);
    configuration.setTimeoutIntervalForResource(TIME_LIMIT);
    configuration
}

fn start(
    request: &NSURLRequest,
    configuration: &NSURLSessionConfiguration,
    limit: usize,
    answered: Answered,
) {
    let collector = Collector::new(limit, answered);
    let delegate = ProtocolObject::from_ref(&*collector);
    // SAFETY: the collector can be used on any thread. Without a queue, the session
    // makes one that calls it one at a time.
    let session = unsafe {
        NSURLSession::sessionWithConfiguration_delegate_delegateQueue(
            configuration,
            Some(delegate),
            None,
        )
    };
    session.dataTaskWithRequest(request).resume();
    // It ends when the task does, and keeps itself and the collector alive until then.
    session.finishTasksAndInvalidate();
}

struct Collecting {
    limit: usize,
    bytes: Mutex<Vec<u8>>,
    answered: Mutex<Option<Answered>>,
}

define_class!(
    // SAFETY: NSObject asks nothing of its subclasses, and this has no `Drop`.
    #[unsafe(super(NSObject))]
    #[ivars = Collecting]
    struct Collector;

    // SAFETY: NSObjectProtocol has no requirements.
    unsafe impl NSObjectProtocol for Collector {}

    // SAFETY: nor has this one.
    unsafe impl NSURLSessionDelegate for Collector {}

    // SAFETY: the signature is that of the protocol.
    unsafe impl NSURLSessionTaskDelegate for Collector {
        /// GitHub does this when the repository has got another name. Without this
        /// method, macOS would go wherever it is sent.
        #[unsafe(method(URLSession:task:willPerformHTTPRedirection:newRequest:completionHandler:))]
        fn sent_on(
            &self,
            _: &NSURLSession,
            _: &NSURLSessionTask,
            _: &NSHTTPURLResponse,
            request: &NSURLRequest,
            go_on: &DynBlock<dyn Fn(*mut NSURLRequest)>,
        ) {
            let request = match is_github(request) {
                true => ptr::from_ref(request).cast_mut(),
                false => ptr::null_mut(),
            };
            go_on.call((request,));
        }

        #[unsafe(method(URLSession:task:didCompleteWithError:))]
        fn completed(&self, _: &NSURLSession, task: &NSURLSessionTask, error: Option<&NSError>) {
            let answered = self.ivars().answered.lock().unwrap().take();
            let bytes = std::mem::take(&mut *self.ivars().bytes.lock().unwrap());
            if let Some(answered) = answered {
                answered((error.is_none() && is_found(task)).then_some(bytes));
            }
        }
    }

    // SAFETY: as above.
    unsafe impl NSURLSessionDataDelegate for Collector {
        #[unsafe(method(URLSession:dataTask:didReceiveData:))]
        fn received(&self, _: &NSURLSession, task: &NSURLSessionDataTask, data: &NSData) {
            let mut bytes = self.ivars().bytes.lock().unwrap();
            if bytes.len() + data.length() > self.ivars().limit {
                // It then completes with an error.
                task.cancel();
            } else {
                bytes.extend(data.to_vec());
            }
        }
    }
);

impl Collector {
    fn new(limit: usize, answered: Answered) -> Retained<Self> {
        let this = Self::alloc().set_ivars(Collecting {
            limit,
            bytes: Mutex::default(),
            answered: Mutex::new(Some(answered)),
        });
        // SAFETY: the signature of `init` of NSObject.
        unsafe { msg_send![super(this), init] }
    }
}

/// Whether it goes to where releases are asked for, and safely.
fn is_github(request: &NSURLRequest) -> bool {
    let Some(url) = request.URL() else {
        return false;
    };
    let is = |part: Option<Retained<NSString>>, expected: &str| {
        part.is_some_and(|part| part.to_string().eq_ignore_ascii_case(expected))
    };
    is(url.scheme(), "https")
        && is(url.host(), "api.github.com")
        && url.port().is_none_or(|port| port.as_i64() == 443)
        && url.user().is_none()
}

fn is_found(task: &NSURLSessionTask) -> bool {
    let response = task.response();
    let response = response.and_then(|response| response.downcast::<NSHTTPURLResponse>().ok());
    response.is_some_and(|response| response.statusCode() == 200)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use objc2::ClassType;
    use objc2::runtime::AnyClass;
    use objc2_foundation::{
        NSArray, NSCopying, NSURLCacheStoragePolicy, NSURLProtocol, NSURLProtocolClient,
        NSURLResponse,
    };

    use super::*;

    define_class!(
        // SAFETY: the methods that a subclass of NSURLProtocol must have are here, and
        // this has no `Drop`.
        /// Answers addresses that begin with “stub:” within this process.
        #[unsafe(super(NSURLProtocol))]
        struct Stub;

        impl Stub {
            #[unsafe(method(canInitWithRequest:))]
            fn can_init(_: &NSURLRequest) -> bool {
                true
            }

            #[unsafe(method_id(canonicalRequestForRequest:))]
            fn canonical(request: &NSURLRequest) -> Retained<NSURLRequest> {
                request.copy()
            }

            #[unsafe(method(startLoading))]
            fn start_loading(&self) {
                self.load();
            }

            #[unsafe(method(stopLoading))]
            fn stop_loading(&self) {}
        }
    );

    impl Stub {
        fn load(&self) {
            let request = self.request();
            let url = request.URL().unwrap();
            let host = url.host().unwrap().to_string();
            let (status, bytes) = match host.as_str() {
                "silent" => return,
                // Where a request was sent on to.
                _ if url.scheme().unwrap().to_string() != "stub" => (200, b"there".to_vec()),
                moved if moved.starts_with("moved-") => (301, b"{}".to_vec()),
                "missing" => (404, b"{}".to_vec()),
                "long" => (200, vec![b'x'; LIMIT + 1]),
                "fits" => (200, vec![b'x'; LIMIT]),
                "headers" => {
                    let names = ["User-Agent", "Accept-Language", "Accept", "Cookie"];
                    let lines = names.map(|name| {
                        let value = request.valueForHTTPHeaderField(&NSString::from_str(name));
                        format!("{name}: {}", value.map_or("-".into(), |it| it.to_string()))
                    });
                    (200, lines.join("\n").into_bytes())
                }
                other => panic!("{other}"),
            };
            let response = NSHTTPURLResponse::initWithURL_statusCode_HTTPVersion_headerFields(
                NSHTTPURLResponse::alloc(),
                &url,
                status,
                None,
                None,
            )
            .unwrap();
            let response: &NSURLResponse = &response;
            let client = self.client().unwrap();
            if status == 301 {
                let number: usize = host["moved-".len()..].parse().unwrap();
                let other = super::request(MOVED[number].0).unwrap();
                client.URLProtocol_wasRedirectedToRequest_redirectResponse(self, &other, response);
            }
            client.URLProtocol_didReceiveResponse_cacheStoragePolicy(
                self,
                response,
                NSURLCacheStoragePolicy::NotAllowed,
            );
            client.URLProtocol_didLoadData(self, &NSData::with_bytes(&bytes));
            client.URLProtocolDidFinishLoading(self);
        }
    }

    const LIMIT: usize = 120;

    /// What `start` gets from the stub, and nothing from elsewhere.
    fn get(host: &str, seconds: f64) -> Option<Vec<u8>> {
        let configuration = configuration();
        let stub: &AnyClass = Stub::class();
        // SAFETY: the array holds classes that are subclasses of NSURLProtocol.
        unsafe { configuration.setProtocolClasses(Some(&NSArray::from_slice(&[stub]))) };
        configuration.setTimeoutIntervalForResource(seconds);
        let request = request(&format!("stub://{host}/")).unwrap();
        let (sender, answers) = crossbeam_channel::unbounded();
        let answered = Box::new(move |answer| sender.send(answer).unwrap());
        start(&request, &configuration, LIMIT, answered);
        answers.recv_timeout(Duration::from_secs(30)).unwrap()
    }

    #[test]
    fn an_answer_comes_whole_or_not_at_all() {
        assert_eq!(get("fits", 10.0), Some(vec![b'x'; LIMIT]));
        assert_eq!(get("long", 10.0), None);
        assert_eq!(get("missing", 10.0), None);
    }

    /// Where a site sends a request on to, and whether it goes there.
    const MOVED: [(&str, bool); 10] = [
        (
            "https://api.github.com/repositories/1/releases/latest",
            true,
        ),
        ("https://API.github.com:443/repositories/1", true),
        ("http://api.github.com/repositories/1", false),
        ("https://api.github.com:8443/repositories/1", false),
        ("https://github.com/repositories/1", false),
        ("https://api.github.com.example.com/", false),
        ("https://api.github.com@example.com/", false),
        ("https://name:word@api.github.com/", false),
        ("https://example.com/api.github.com", false),
        ("stub://fits/", false),
    ];

    #[test]
    fn a_request_is_sent_on_only_within_github() {
        for (number, (address, goes_there)) in MOVED.into_iter().enumerate() {
            let start = Instant::now();
            let answer = get(&format!("moved-{number}"), 10.0);
            assert_eq!(answer, goes_there.then(|| b"there".to_vec()), "{address}");
            assert!(start.elapsed() < Duration::from_secs(9), "{address}");
        }
    }

    #[test]
    fn a_site_that_says_nothing_is_given_up() {
        let start = Instant::now();
        assert_eq!(get("silent", 0.5), None);
        assert!(start.elapsed() >= Duration::from_millis(400));
        assert_eq!(configuration().timeoutIntervalForResource(), 10.0);
        assert_eq!(configuration().timeoutIntervalForRequest(), 10.0);
    }

    #[test]
    fn a_request_says_only_the_name_of_the_program() {
        let headers = String::from_utf8(get("headers", 10.0).unwrap()).unwrap();
        let expected = "User-Agent: BenPhotoCuller\nAccept-Language: en\n\
            Accept: application/vnd.github+json\nCookie: -";
        assert_eq!(headers, expected);
    }

    #[test]
    fn nothing_is_kept_on_the_disk() {
        let configuration = configuration();
        assert!(configuration.HTTPCookieStorage().is_none());
        assert!(configuration.URLCache().is_none());
        assert!(configuration.URLCredentialStorage().is_none());
        assert!(!configuration.HTTPShouldSetCookies());
    }

    #[test]
    fn an_address_that_is_none_fails() {
        let (sender, answers) = crossbeam_channel::unbounded();
        let answered = Box::new(move |answer| sender.send(answer).unwrap());
        fetch("", 100, answered);
        let answer = answers.recv_timeout(Duration::from_secs(30)).unwrap();
        assert_eq!(answer, None);
    }
}
