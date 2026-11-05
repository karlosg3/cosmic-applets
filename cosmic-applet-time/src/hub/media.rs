use cosmic::{
    Element, Task, iced::{Alignment, ContentFit, Subscription}, widget::{button, column, icon, image, row, text},
};
use mpris2_zbus::player::PlaybackStatus;

use super::mpris::{self, MprisRequest, MprisUpdate, PlayerStatus};

#[derive(Debug, Clone)]
pub enum Message {
    Mpris(MprisUpdate),
    Request(MprisRequest),
    RequestDone,
    ArtLoaded(String, Option<Vec<u8>>),
}

#[derive(Default)]
pub struct Media {
    status: Option<PlayerStatus>,
    art: Option<(String, image::Handle)>,
}

impl Media {
    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Mpris(MprisUpdate::Player(p)) => {
                let have = self.art.as_ref().map(|(url, _)| url);
                let task = match &p.art_url {
                    Some(url) if Some(url) != have => {
                        let url = url.clone();
                        Task::future(async move {
                            let bytes = Self::load_art(url.clone()).await;
                            Message::ArtLoaded(url, bytes)
                        })
                    }
                    Some(_) => Task::none(),
                    None => {
                        self.art = None;
                        Task::none()
                    }
                };
                self.status = Some(p);
                return task;
            },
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
            Message::ArtLoaded(url, bytes) => {
                let is_current = self.status.as_ref()
                    .and_then(|s| s.art_url.as_deref()) == Some(url.as_str());
                if let (true, Some(bytes)) = (is_current, bytes) {
                    self.art = Some((url, image::Handle::from_bytes(bytes)));
                }
            }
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

        let cover: Element<'_, Message> = match &self.art {
            Some((_, handle)) => image(handle.clone())
                .width(96)
                .height(96)
                .content_fit(ContentFit::Cover)
                .border_radius([8.0;4])
                .into(),
            None => icon::from_name("audio-x-generic-symbolic").size(96).into(),
        };

        row![
            cover,
            column![
                text::heading(title),
                text::body(artists),
                controls,
            ]
            .spacing(4),
        ]
        .align_y(Alignment::Center)
        .spacing(12)
        .into()
    }

    pub async fn load_art(url: String) -> Option<Vec<u8>> {
        if let Some(path) = url.strip_prefix("file://") {
            tokio::fs::read(path).await.ok()
        } else if url.starts_with("http") {
            let resp = reqwest::get(&url).await.ok()?;
            resp.bytes().await.ok().map(|b| b.to_vec())
        } else {
            None
        }
    }
}
