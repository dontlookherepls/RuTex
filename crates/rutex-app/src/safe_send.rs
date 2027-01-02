use relm4::{Component, ComponentSender};

pub(crate) trait SafeSender<T: Component> {
    fn send_or_ignore(&self, message: T::Input);
}

impl<T: Component> SafeSender<T> for ComponentSender<T> {
    fn send_or_ignore(&self, message: T::Input) {
        let _ = self.input_sender().send(message);
    }
}
