use cosmic::{
    Element, Task,
    iced::{Alignment, Length, Subscription},
    widget::{container, text},
};

mod media;
mod mpris;

#[derive(Debug, Clone)]
pub enum Message {
    Media(media::Message),
}

#[derive(Default)]
pub struct Hub {
    media: media::Media,
}

impl Hub {
    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Media(msg) => self.media.update(msg).map(Message::Media),
        }
    }

    pub fn view(&self) -> Element<'_, Message> {
        container(self.media.view().map(Message::Media))
            .width(Length::Fill)
            .padding(20)
            .align_x(Alignment::Center)
            .align_y(Alignment::Start)
            .into()
    }

    pub fn subscription(&self) -> Subscription<Message> {
        self.media.subscription().map(Message::Media)
    }
}
