use cosmic::{Element, iced::Subscription, widget::{column, text}};

use super::mpris::{self, MprisUpdate, PlayerStatus};

#[derive(Debug, Clone)]
pub enum Message {
    Mpris(MprisUpdate),
}

#[derive(Default)]
pub struct Media {
    status: Option<PlayerStatus>,
}

impl Media {
    pub fn update(&mut self, message: Message) {
        match message {
            Message::Mpris(MprisUpdate::Player(p)) => self.status = Some(p),
            Message::Mpris(MprisUpdate::Setup | MprisUpdate::Finished) => self.status = None,
        }
    }

    pub fn subscription(&self) -> Subscription<Message> {
        mpris::mpris_subscription("hub-mpris").map(Message::Mpris)
    }

    pub fn view(&self) -> Element<'_, Message> {
        let Some(status) = &self.status else {
            return text::body("Insert 20 V-Bucks to continue").into();
        };

        let title: &str = status
            .title
            .as_deref()
            .unwrap_or("Some shit");

        let artists = status
            .artists
            .as_deref()
            .map(|list| list.join(", "))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Not Kanye West".to_string());

        column![
            text::heading(title),
            text::body(artists),
        ]
        .spacing(4)
        .into()
    }
}
