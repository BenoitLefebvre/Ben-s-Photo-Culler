//! A message of the system itself, for when the app has no window any more.

use objc2_core_foundation::{
    CFString, CFUserNotification, kCFUserNotificationAlternateResponse,
    kCFUserNotificationDefaultResponse, kCFUserNotificationStopAlertLevel,
};

use crate::unsaved::{Answer, Question};

/// After this many seconds without an answer, the app ends: it must not keep a logout
/// waiting for good.
const LIMIT: f64 = 60.0;
/// The part of the response that says which button it was.
const BUTTON: usize = 3;

/// Another program of the system shows it, so this needs no event loop, which has
/// already ended.
pub fn ask_at_end(question: &Question) -> Answer {
    let text = CFString::from_str;
    let mut response = 0;
    // SAFETY: the strings live until it returns, and `response` can be written to.
    let error = unsafe {
        CFUserNotification::display_alert(
            LIMIT,
            kCFUserNotificationStopAlertLevel,
            None,
            None,
            None,
            Some(&text(&question.title)),
            Some(&text(&question.text)),
            Some(&text("Try Again")),
            Some(&text("Quit Without Saving")),
            None,
            &mut response,
        )
    };
    let button = response & BUTTON;
    if error != 0 {
        Answer::Nothing
    } else if button == kCFUserNotificationDefaultResponse {
        Answer::TryAgain
    } else if button == kCFUserNotificationAlternateResponse {
        Answer::Quit
    } else {
        Answer::Nothing
    }
}
