//! Dragging files out of the window, to another app or back into it.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

use block2::RcBlock;
use eframe::egui::{Event, Modifiers, PointerButton, Pos2, RawInput, pos2};
use objc2::rc::{Retained, Weak, autoreleasepool};
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSBezierPath, NSColor, NSDragOperation, NSDraggingContext, NSDraggingFormation,
    NSDraggingItem, NSDraggingSession, NSDraggingSource, NSEvent, NSEventModifierFlags,
    NSEventType, NSFont, NSFontAttributeName, NSForegroundColorAttributeName, NSImage,
    NSStringDrawing, NSView,
};
use objc2_foundation::{
    NSArray, NSDictionary, NSPoint, NSProcessInfo, NSRect, NSSize, NSString, NSURL,
};

use super::{in_view, view};
use crate::platform::DragResult;

type Done = Box<dyn FnOnce(DragResult)>;

/// How far the plate is from the pointer, and how much room its text has inside.
const BESIDE: (f64, f64) = (12.0, 8.0);
const PADDING: (f64, f64) = (10.0, 5.0);
/// Where the button is let go for egui: beside the window, so that nothing in it
/// takes this for a drop.
const OUTSIDE: f32 = -10.0;

thread_local! {
    /// macOS does not promise to keep it as long as the drag lasts.
    static SOURCE: RefCell<Option<Retained<Source>>> = const { RefCell::new(None) };
    static IS_DRAGGING: Cell<bool> = const { Cell::new(false) };
    /// egui still believes that the button is down.
    static IS_RELEASE_DUE: Cell<bool> = const { Cell::new(false) };
}

struct Drag {
    done: Cell<Option<Done>>,
    /// What the files are dragged from. The source stays after the drag, and must
    /// not keep the window.
    view: Weak<NSView>,
}

define_class!(
    // SAFETY: NSObject asks nothing of its subclasses, and this has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Drag]
    struct Source;

    // SAFETY: NSObjectProtocol asks nothing.
    unsafe impl NSObjectProtocol for Source {}

    // SAFETY: the methods have the signatures of the protocol.
    unsafe impl NSDraggingSource for Source {
        /// The same for other apps and for our own window, whose answer is
        /// always "copy": it would refuse everything else. Finder and the Trash
        /// in the Dock go by this. But every app gets the real paths, and could
        /// still change the files, as with "Open in": this is no protection.
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn mask(&self, _: &NSDraggingSession, _: NSDraggingContext) -> NSDragOperation {
            NSDragOperation::Copy
        }

        /// Else Cmd would ask for a move and leave nothing of "copy".
        #[unsafe(method(ignoreModifierKeysForDraggingSession:))]
        fn ignores_modifiers(&self, _: &NSDraggingSession) -> bool {
            true
        }

        #[unsafe(method(draggingSession:endedAtPoint:operation:))]
        fn ended(&self, _: &NSDraggingSession, at: NSPoint, operation: NSDragOperation) {
            let at = self.ivars().view.load().and_then(|view| {
                let at = view.window()?.convertPointFromScreen(at);
                Some(in_view(&view, at))
            });
            self.finish(operation != NSDragOperation::None, at);
        }
    }
);

impl Source {
    fn new(mtm: MainThreadMarker, view: Weak<NSView>, done: Done) -> Retained<Self> {
        let done = Cell::new(Some(done));
        let this = Self::alloc(mtm).set_ivars(Drag { done, view });
        // SAFETY: the signature of `init` of NSObject.
        unsafe { msg_send![super(this), init] }
    }

    /// The first call counts. A later one could be about another drag.
    fn finish(&self, was_dropped: bool, at: Option<Pos2>) {
        if let Some(done) = self.ivars().done.take() {
            IS_DRAGGING.set(false);
            IS_RELEASE_DUE.set(true);
            done(DragResult {
                was_dropped,
                at,
                keys: modifiers(),
            });
        }
    }
}

/// Hands `files` to macOS, which from now on follows the pointer until the button
/// is let go. To be called while the button is down. `label` is drawn beside the
/// pointer, such as "12 photos". The files can be copied, but not moved.
///
/// `done` is called on this thread, outside of any frame, so it has to ask for
/// one. False, without a call of `done`, if no drag could start.
pub fn start_drag(frame: &eframe::Frame, files: &[PathBuf], label: &str, done: Done) -> bool {
    let is_down = NSEvent::pressedMouseButtons() & 1 == 1;
    if files.is_empty() || !is_down || is_dragging_out() {
        return false;
    }
    let (Some(mtm), Some(view)) = (MainThreadMarker::new(), view(frame)) else {
        return false;
    };
    autoreleasepool(|_| {
        let Some(event) = mouse_event(mtm, &view) else {
            return false;
        };
        let at = view.convertPoint_fromView(event.locationInWindow(), None);
        let Some(items) = items(files, label, at) else {
            return false;
        };
        let items = NSArray::from_retained_slice(&items);
        begin(
            &view,
            &items,
            &event,
            Source::new(mtm, Weak::from_retained(&view), done),
        )
    })
}

/// `view` is an `NSView`. False if macOS refuses.
fn begin(
    view: &AnyObject,
    items: &NSArray<NSDraggingItem>,
    event: &NSEvent,
    source: Retained<Source>,
) -> bool {
    // Before the call, in case that ends the drag at once.
    IS_DRAGGING.set(true);
    SOURCE.replace(Some(source.clone()));
    let source: &ProtocolObject<dyn NSDraggingSource> = ProtocolObject::from_ref(&*source);
    // SAFETY: the signature of the method, which is not promised to return a
    // session although its binding says so.
    let session: Option<Retained<NSDraggingSession>> = unsafe {
        msg_send![view, beginDraggingSessionWithItems: items, event: event, source: source]
    };
    let Some(session) = session else {
        IS_DRAGGING.set(false);
        SOURCE.take();
        return false;
    };
    // The other items have no picture that could be piled up.
    session.setDraggingFormation(NSDraggingFormation::None);
    true
}

/// Whether macOS still follows a drag of `start_drag`.
fn is_dragging_out() -> bool {
    IS_DRAGGING.get()
}

/// The keys that are held now, by the system. During a drag, the window is told
/// of none.
pub fn modifiers() -> Modifiers {
    modifiers_of(NSEvent::modifierFlags_class())
}

fn modifiers_of(flags: NSEventModifierFlags) -> Modifiers {
    let is_command = flags.contains(NSEventModifierFlags::Command);
    Modifiers {
        alt: flags.contains(NSEventModifierFlags::Option),
        ctrl: flags.contains(NSEventModifierFlags::Control),
        shift: flags.contains(NSEventModifierFlags::Shift),
        mac_cmd: is_command,
        command: is_command,
    }
}

/// Tells egui that the button is up, once after each drag. macOS keeps that to
/// itself. For `eframe::App::raw_input_hook`.
///
/// macOS keeps presses to itself too, as long as it follows a drag. So with one,
/// a drag whose end was never told is over.
pub fn end_drag_input(raw: &mut RawInput) {
    let is_press = |event: &Event| {
        matches!(
            event,
            Event::PointerButton {
                button: PointerButton::Primary,
                pressed: true,
                ..
            }
        )
    };
    if is_dragging_out() && raw.events.iter().any(is_press) {
        let source = SOURCE.with_borrow(Clone::clone);
        source.inspect(|source| source.finish(false, None));
        IS_DRAGGING.set(false);
    }
    if !IS_RELEASE_DUE.take() {
        return;
    }
    let release = Event::PointerButton {
        pos: pos2(OUTSIDE, OUTSIDE),
        button: PointerButton::Primary,
        pressed: false,
        modifiers: modifiers(),
    };
    // Before all that the window has been told since, such as the next press.
    raw.events.splice(0..0, [release, Event::PointerGone]);
}

/// What the drag begins with: the event being handled if that is one of the
/// button in this window, or else one made up where the pointer is.
fn mouse_event(mtm: MainThreadMarker, view: &NSView) -> Option<Retained<NSEvent>> {
    let window = view.window()?;
    let current = NSApplication::sharedApplication(mtm).currentEvent();
    let is_fitting = |event: &Retained<NSEvent>| {
        let kind = event.r#type();
        matches!(
            kind,
            NSEventType::LeftMouseDown | NSEventType::LeftMouseDragged
        ) && event.windowNumber() == window.windowNumber()
    };
    current.filter(is_fitting).or_else(|| {
        NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            NSEventType::LeftMouseDragged,
            window.mouseLocationOutsideOfEventStream(),
            NSEvent::modifierFlags_class(),
            NSProcessInfo::processInfo().systemUptime(),
            window.windowNumber(),
            None,
            0,
            1,
            1.0,
        )
    })
}

/// One item for each file, the first with the plate beside `at`. `None` if macOS
/// does not accept a path.
fn items(files: &[PathBuf], label: &str, at: NSPoint) -> Option<Vec<Retained<NSDraggingItem>>> {
    let picture = plate(label);
    let start = NSPoint::new(at.x + BESIDE.0, at.y + BESIDE.1);
    let place = NSRect::new(start, picture.size());
    let items = files.iter().enumerate().map(|(index, file)| {
        let url = url(file)?;
        let writer = ProtocolObject::from_ref(&*url);
        let item = NSDraggingItem::initWithPasteboardWriter(NSDraggingItem::alloc(), writer);
        let picture = (index == 0).then_some::<&AnyObject>(&picture);
        // SAFETY: an image is one of the kinds of contents there are.
        unsafe { item.setDraggingFrame_contents(place, picture) };
        Some(item)
    });
    items.collect()
}

/// Without a look at the disk.
fn url(file: &Path) -> Option<Retained<NSURL>> {
    NSURL::from_file_path(file)
}

/// `label` on a dark plate. It is drawn anew for each display.
fn plate(label: &str) -> Retained<NSImage> {
    let text = NSString::from_str(label);
    let font = NSFont::boldSystemFontOfSize(13.0);
    let color = NSColor::whiteColor();
    // SAFETY: constants of the system, valid as long as the app runs.
    let keys = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
    let values: [&AnyObject; 2] = [&font, &color];
    let style = NSDictionary::from_slices(&keys, &values);
    // SAFETY: the values are of the types that the keys ask for.
    let room = unsafe { text.sizeWithAttributes(Some(&style)) };
    let size = NSSize::new(
        room.width.ceil() + 2.0 * PADDING.0,
        room.height.ceil() + 2.0 * PADDING.1,
    );
    let draw = RcBlock::new(move |area: NSRect| {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.13, 0.13, 0.13, 0.92).setFill();
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(area, 6.0, 6.0).fill();
        let start = NSPoint::new(area.origin.x + PADDING.0, area.origin.y + PADDING.1);
        // SAFETY: as above.
        unsafe { text.drawAtPoint_withAttributes(start, Some(&style)) };
        Bool::YES
    });
    NSImage::imageWithSize_flipped_drawingHandler(size, false, &draw)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use culler_core::composed_path;
    use objc2_app_kit::{
        NSBitmapImageRep, NSPasteboard, NSPasteboardTypeFileURL, NSPasteboardWriting,
    };

    use super::*;

    /// Tests do not run on the main thread.
    fn source(done: Done) -> Retained<Source> {
        // SAFETY: the source is an NSObject with a cell and no view in it, used by
        // this thread alone, and is given to no window.
        Source::new(
            unsafe { MainThreadMarker::new_unchecked() },
            Weak::default(),
            done,
        )
    }

    fn end(source: &Source, operation: NSDragOperation) {
        let session = NSDraggingSession::new();
        source.draggingSession_endedAtPoint_operation(&session, NSPoint::new(0.0, 0.0), operation);
    }

    #[test]
    fn files_can_be_copied_and_nothing_else() {
        let source = source(Box::new(|_| {}));
        let source: &ProtocolObject<dyn NSDraggingSource> = ProtocolObject::from_ref(&*source);
        let session = NSDraggingSession::new();
        for context in [
            NSDraggingContext::OutsideApplication,
            NSDraggingContext::WithinApplication,
        ] {
            let mask =
                source.draggingSession_sourceOperationMaskForDraggingContext(&session, context);
            assert_eq!(mask, NSDragOperation::Copy);
        }
        assert!(source.ignoreModifierKeysForDraggingSession(&session));
    }

    #[test]
    fn every_file_arrives_under_its_own_path() {
        let files = ["/a/IMG 1.CR3", "/a/Été d'or/Zoë.jpg", "/a/Nº #3 100% ?.jpg"];
        let files = files.map(PathBuf::from);
        let items = items(&files, "3 photos", NSPoint::new(5.0, 5.0)).unwrap();
        assert_eq!(items.len(), 3);
        let board = NSPasteboard::pasteboardWithUniqueName();
        let writers: Vec<_> = items
            .iter()
            .map(|item| item.item().downcast::<NSURL>().unwrap())
            .map(ProtocolObject::<dyn NSPasteboardWriting>::from_retained)
            .collect();
        board.clearContents();
        assert!(board.writeObjects(&NSArray::from_retained_slice(&writers)));

        let on_board = board.pasteboardItems().unwrap();
        // SAFETY: a constant of the system.
        let kind = unsafe { NSPasteboardTypeFileURL };
        let paths: Vec<_> = on_board
            .iter()
            .map(|item| item.stringForType(kind).unwrap())
            .map(|url| NSURL::URLWithString(&url).unwrap().to_file_path().unwrap())
            .collect();
        // macOS spells accents in two parts. For it, that is the same path.
        let composed: Vec<_> = paths.iter().map(|path| composed_path(path)).collect();
        assert_eq!(composed, files);

        // What winit reads when they are dropped on our own window.
        let names = board.propertyListForType(&NSString::from_str("NSFilenamesPboardType"));
        let names = names.unwrap().downcast::<NSArray>().unwrap();
        let names: Vec<_> = names
            .iter()
            .map(|name| PathBuf::from(name.downcast::<NSString>().unwrap().to_string()))
            .collect();
        assert_eq!(names, files);
        // SAFETY: the signature of the method. Nobody else knows this pasteboard.
        let () = unsafe { msg_send![&*board, releaseGlobally] };
    }

    #[test]
    fn one_plate_stands_for_all_files() {
        let files = ["/a/1.jpg", "/a/2.jpg"].map(PathBuf::from);
        let items = items(&files, "2 photos", NSPoint::new(100.0, 50.0)).unwrap();
        let pictures = |item: &NSDraggingItem| {
            let parts = item.imageComponents().unwrap_or_default();
            parts
                .iter()
                .filter(|part| part.contents().is_some())
                .count()
        };
        assert_eq!([pictures(&items[0]), pictures(&items[1])], [1, 0]);
        let frame = items[0].draggingFrame();
        assert!(frame.origin.x > 100.0 && frame.origin.y > 50.0);
        assert!(frame.size.width > 50.0 && frame.size.height > 20.0);
    }

    #[test]
    fn the_plate_shows_its_text() {
        let light = |label: &str| {
            let image = plate(label).TIFFRepresentation().unwrap();
            let image = NSBitmapImageRep::imageRepWithData(&image).unwrap();
            let (width, height) = (image.pixelsWide(), image.pixelsHigh());
            let all = (0..width).flat_map(|x| (0..height).map(move |y| (x, y)));
            let bright = |&(x, y): &(isize, isize)| {
                let color = image.colorAtX_y(x, y).unwrap();
                color.alphaComponent() > 0.9 && color.redComponent() > 0.8
            };
            (width, all.filter(bright).count())
        };
        let (narrow, few) = light("1 photo");
        let (wide, many) = light("1,234 photos");
        assert!(few > 20 && many > few && wide > narrow);
    }

    #[test]
    fn a_path_that_macos_refuses_starts_nothing() {
        let files = ["/a/1.jpg", "/a/\0"].map(PathBuf::from);
        assert!(items(&files, "2 photos", NSPoint::new(0.0, 0.0)).is_none());
    }

    #[test]
    fn egui_is_told_once_that_the_button_is_up() {
        let mut raw = RawInput::default();
        end_drag_input(&mut raw);
        assert!(raw.events.is_empty());

        let results = Rc::new(RefCell::new(Vec::new()));
        for (operation, was_dropped) in [
            (NSDragOperation::Copy, true),
            (NSDragOperation::None, false),
        ] {
            let told = Rc::clone(&results);
            let source = source(Box::new(move |result| {
                assert!(!is_dragging_out());
                told.borrow_mut().push(result.was_dropped);
            }));
            IS_DRAGGING.set(true);
            end(&source, operation);
            assert_eq!(results.take(), [was_dropped]);

            let mut raw = RawInput::default();
            end_drag_input(&mut raw);
            let [
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    ..
                },
                Event::PointerGone,
            ] = raw.events[..]
            else {
                panic!("{:?}", raw.events);
            };
            assert!(pos.x < 0.0 && pos.y < 0.0);
            raw.events.clear();
            end_drag_input(&mut raw);
            assert!(raw.events.is_empty());
        }
    }

    #[test]
    fn the_next_press_counts_after_the_drag() {
        end(&source(Box::new(|_| {})), NSDragOperation::None);
        let mut raw = RawInput::default();
        raw.events.push(Event::PointerMoved(pos2(5.0, 5.0)));
        end_drag_input(&mut raw);
        assert!(matches!(
            raw.events[..],
            [
                Event::PointerButton { pressed: false, .. },
                Event::PointerGone,
                Event::PointerMoved(_),
            ]
        ));
    }

    #[test]
    fn a_press_proves_that_the_drag_is_over() {
        let told = Rc::new(RefCell::new(Vec::new()));
        let results = Rc::clone(&told);
        let lost = source(Box::new(move |result| {
            results.borrow_mut().push(result.was_dropped);
        }));
        IS_DRAGGING.set(true);
        SOURCE.replace(Some(lost.clone()));
        let button = |button, pressed| Event::PointerButton {
            pos: pos2(5.0, 5.0),
            button,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let hook = |events: Vec<Event>| {
            let mut raw = RawInput {
                events,
                ..RawInput::default()
            };
            end_drag_input(&mut raw);
            raw.events
        };
        for others in [
            vec![Event::PointerMoved(pos2(5.0, 5.0))],
            vec![button(PointerButton::Secondary, true)],
            vec![button(PointerButton::Primary, false)],
        ] {
            assert_eq!(hook(others.clone()), others);
            assert!(is_dragging_out() && told.borrow().is_empty());
        }

        let press = button(PointerButton::Primary, true);
        let events = hook(vec![press.clone()]);
        assert!(!is_dragging_out());
        assert_eq!(told.take(), [false]);
        let [release, Event::PointerGone, last] = &events[..] else {
            panic!("{events:?}");
        };
        let is_release = matches!(release, Event::PointerButton { pressed: false, .. });
        assert!(is_release && *last == press);

        // The end that comes after all is not for the drag that runs by then.
        IS_DRAGGING.set(true);
        end(&lost, NSDragOperation::Copy);
        assert!(is_dragging_out() && told.borrow().is_empty());
        IS_DRAGGING.set(false);
        assert_eq!(hook(vec![press.clone()]), [press]);
    }

    define_class!(
        // SAFETY: NSObject asks nothing of its subclasses, and this has no `Drop`.
        #[unsafe(super(NSObject))]
        struct Refusing;

        impl Refusing {
            #[unsafe(method(beginDraggingSessionWithItems:event:source:))]
            fn begin(&self, _: &AnyObject, _: &NSEvent, _: &AnyObject) -> *mut NSDraggingSession {
                std::ptr::null_mut()
            }
        }
    );

    #[test]
    fn a_drag_that_macos_refuses_is_none() {
        // SAFETY: the signature of `init` of NSObject.
        let view: Retained<Refusing> = unsafe { msg_send![Refusing::alloc(), init] };
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            NSEventType::LeftMouseDragged,
            NSPoint::new(0.0, 0.0),
            NSEventModifierFlags::empty(),
            0.0,
            0,
            None,
            0,
            1,
            1.0,
        );
        let items = items(&["/a/1.jpg".into()], "1 photo", NSPoint::new(0.0, 0.0)).unwrap();
        let items = NSArray::from_retained_slice(&items);
        let source = source(Box::new(|_| panic!("no drag has ended")));
        assert!(!begin(&view, &items, &event.unwrap(), source));
        assert!(!is_dragging_out());
        assert!(SOURCE.with_borrow(Option::is_none));
        let mut raw = RawInput::default();
        end_drag_input(&mut raw);
        assert!(raw.events.is_empty());
    }

    #[test]
    fn egui_ends_its_own_drag_without_a_click() {
        use eframe::egui::{CentralPanel, Context, Pos2, Sense, vec2};
        let ctx = Context::default();
        let draw = |events: Vec<Event>, is_over: bool| {
            let mut raw = RawInput {
                events,
                ..RawInput::default()
            };
            if is_over {
                end(&source(Box::new(|_| {})), NSDragOperation::Copy);
            }
            end_drag_input(&mut raw);
            let mut seen = (false, false, false);
            let mut output = ctx.run_ui(raw, |ui| {
                CentralPanel::default().show(ui, |ui| {
                    let (_, all) =
                        ui.allocate_exact_size(vec2(200.0, 200.0), Sense::click_and_drag());
                    seen = (all.dragged(), all.drag_stopped(), all.clicked());
                });
            });
            output.textures_delta.clear();
            (seen, ctx.input(|input| input.pointer.any_down()))
        };
        let press = |pos: Pos2| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        };
        let start = pos2(50.0, 50.0);
        draw(vec![Event::PointerMoved(start)], false);
        draw(vec![press(start)], false);
        let moved = draw(vec![Event::PointerMoved(pos2(90.0, 50.0))], false);
        assert_eq!(moved, ((true, false, false), true));
        // The pointer leaves the window with the button down.
        let gone = draw(vec![Event::PointerGone], false);
        assert_eq!(gone, ((true, false, false), true));
        let ended = draw(Vec::new(), true);
        assert_eq!(ended, ((false, true, false), false));
        assert_eq!(draw(Vec::new(), false), ((false, false, false), false));
    }

    #[test]
    fn the_keys_of_the_system_become_those_of_egui() {
        use NSEventModifierFlags as Flags;
        for (flags, expected) in [
            (Flags::empty(), Modifiers::NONE),
            (Flags::Option, Modifiers::ALT),
            (Flags::Command, Modifiers::MAC_CMD | Modifiers::COMMAND),
            (
                Flags::Control | Flags::Shift,
                Modifiers::CTRL | Modifiers::SHIFT,
            ),
            (Flags::CapsLock, Modifiers::NONE),
        ] {
            assert_eq!(modifiers_of(flags), expected);
        }
    }
}
