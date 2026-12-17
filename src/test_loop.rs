//! An event loop that a test turns, with a window for every component.
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{EventLoopProxy, Platform, WindowAdapter};
use std::{cell::Cell, rc::Rc, sync::mpsc, time::Duration};

type Event = Box<dyn FnOnce() + Send>;
struct Proxy(mpsc::Sender<Event>);
impl EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> Result<(), slint::EventLoopError> {
        Ok(())
    }
    fn invoke_from_event_loop(&self, event: Event) -> Result<(), slint::EventLoopError> {
        self.0
            .send(event)
            .map_err(|_| slint::EventLoopError::EventLoopTerminated)
    }
}
/// Slint first asks for a proxy for the whole process, which only one test
/// could give. The ones after that are this thread's own.
struct Looping(mpsc::Sender<Event>, Cell<bool>);
impl Platform for Looping {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
    }
    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        self.1
            .replace(true)
            .then(|| Box::new(Proxy(self.0.clone())) as _)
    }
}

pub(crate) struct TestLoop(mpsc::Receiver<Event>);
impl TestLoop {
    pub(crate) fn install() -> Self {
        let (events, receiver) = mpsc::channel();
        slint::platform::set_platform(Box::new(Looping(events, Cell::default()))).unwrap();
        Self(receiver)
    }

    /// Turns the event loop and `runtime` until `done`.
    pub(crate) fn turn_until(&self, runtime: &tokio::runtime::Runtime, done: impl Fn() -> bool) {
        for _ in 0..1000 {
            if done() {
                return;
            }
            runtime.block_on(async { tokio::time::sleep(Duration::from_millis(5)).await });
            slint::platform::update_timers_and_animations();
            self.0.try_iter().for_each(|event| event());
        }
        panic!("it never happened");
    }
}
