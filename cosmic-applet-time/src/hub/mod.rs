use cosmic::{Element, widget::{container, text}, iced::Length};

#[derive(Debug, Clone)]
pub enum Message {

}

#[derive(Default)]
pub struct Hub {

}

impl Hub {
    pub fn update(&mut self, message: Message) {
        match message {}
    }

    pub fn view(&self) -> Element<'_, Message> {
        container(text::body("Nothing playing"))
            .width(Length::Fill)
            .into()
    }
}
