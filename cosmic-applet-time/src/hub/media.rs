use cosmic::{
    Element, Task, iced::Subscription, widget::{button, column, icon, row, text}
};
use mpris2_zbus::player::PlaybackStatus;

use super::mpris::{self, MprisRequest, MprisUpdate, PlayerStatus};

#[derive(Debug, Clone)]
pub enum Message {
    Mpris(MprisUpdate),
    Request(MprisRequest),
    RequestDone,
}

#[derive(Default)]
pub struct Media {
    status: Option<PlayerStatus>,
}

impl Media {
    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Mpris(MprisUpdate::Player(p)) => self.status = Some(p),
            Message::Mpris(MprisUpdate::Setup | MprisUpdate::Finished) => self.status = None,
            Message::Request(req) => {
                let Some(status) = &self.status else {
                    return Task::none();
                };
                let player = status.player.clone();
                return Task::future(async move {
                    let res = match req {
                        MprisRequest::Play => player.play().await,
                        MprisRequest::Pause => player.pause().await,
                        MprisRequest::Next => player.next().await,
                        MprisRequest::Previous => player.previous().await,
                        MprisRequest::Raise => Ok(()),
                    };
                    if let Err(err) = res {
                        tracing::error!("MPRIS request failed: {err}");
                    }
                    Message::RequestDone
                });
            }
            Message::RequestDone  => {}
        }
        Task::none()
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

        let control = |name: &'static str, req: MprisRequest, enabled: bool| {
            button::icon(icon::from_name(name).size(24).symbolic(true)).on_press_maybe(enabled.then_some(Message::Request(req)))
        };

        let play_pause = match status.status {
            PlaybackStatus::Playing => control("media-playback-pause-symbolic", MprisRequest::Pause, status.can_pause),
            _ => control("media-playback-start-symblic", MprisRequest::Play, status.can_play),
        };

        let controls = row![
            control("media-skip-backward-symbolic", MprisRequest::Previous, status.can_go_previous),
            play_pause,
            control("media-skip-forward-symbolic", MprisRequest::Next, status.can_go_next),
        ]
        .spacing(8);

        column![
            text::heading(title),
            text::body(artists),
            controls,
        ]
        .spacing(4)
        .into()
    }
}
