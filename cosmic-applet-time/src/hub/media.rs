use std::time::Duration;

use cosmic::{
    Element, Task,
    iced::{Alignment, ContentFit, Length, Subscription, time},
    theme,
    widget::{button, column, container, icon, image, progress_bar, row, slider, space, text},
};
use jiff_mpris::SignedDuration;
use mpris2_zbus::player::{LoopStatus, PlaybackStatus};
use zbus::names::OwnedBusName;

use super::{
    bt_audio::{self, BtHeadsetProfile},
    mpris::{self, MprisRequest, MprisUpdate, PlayerStatus},
    raise,
};

const RATES: [f64; 5] = [0.75, 1.0, 1.25, 1.5, 2.0];

#[derive(Debug, Clone)]
pub enum Message {
    Mpris(MprisUpdate),
    Request(MprisRequest),
    RequestDone,
    ArtLoaded(String, Option<Vec<u8>>),
    Tick,
    Position(Option<SignedDuration>),
    SeekTo(f32),
    SetVolume(f32),
    ToggleMute,
    CycleRate,
    PrevPlayer,
    NextPlayer,
    BtProfileUpdated(Option<BtHeadsetProfile>),
    SetBtProfile(String),
}

#[derive(Default)]
pub struct Media {
    players: Vec<PlayerStatus>,
    selected_player: Option<OwnedBusName>,
    art: Option<(String, image::Handle)>,
    position: Option<SignedDuration>,
    last_nonzero_volume: Option<f64>,
    bt_profile: Option<BtHeadsetProfile>,
}

fn fmt_time(d: SignedDuration) -> String {
    let s = d.as_secs().max(0);
    format!("{}:{:02}", s / 60, s % 60)
}

impl Media {
    fn current_index(&self) -> Option<usize> {
        if self.players.is_empty() {
            return None;
        }
        if let Some(selected) = &self.selected_player {
            if let Some(idx) = self.players.iter().position(|p| &p.bus_name == selected) {
                return Some(idx);
            }
        }
        Some(0)
    }

    fn current_status(&self) -> Option<&PlayerStatus> {
        self.current_index().and_then(|idx| self.players.get(idx))
    }

    fn current_status_mut(&mut self) -> Option<&mut PlayerStatus> {
        self.current_index()
            .and_then(|idx| self.players.get_mut(idx))
    }

    fn sync_current_player(&mut self) -> Task<Message> {
        let Some(status) = self.current_status() else {
            self.art = None;
            self.position = None;
            return Task::none();
        };

        let have = self.art.as_ref().map(|(url, _)| url);
        let art_task = match &status.art_url {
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

        Task::batch([art_task, Task::done(Message::Tick)])
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Mpris(MprisUpdate::Players { list, active }) => {
                let selected_still_exists = self
                    .selected_player
                    .as_ref()
                    .is_some_and(|sel| list.iter().any(|p| &p.bus_name == sel));

                if !selected_still_exists {
                    self.selected_player = active
                        .or_else(|| list.first().map(|p| p.bus_name.clone()));
                }

                self.players = list;
                return self.sync_current_player();
            }
            Message::Mpris(MprisUpdate::Setup | MprisUpdate::Finished) => {
                self.players.clear();
                self.selected_player = None;
                self.art = None;
                self.position = None;
            }
            Message::PrevPlayer => {
                if self.players.len() > 1 {
                    let idx = self.current_index().unwrap_or(0);
                    let prev = if idx == 0 {
                        self.players.len() - 1
                    } else {
                        idx - 1
                    };
                    self.selected_player = Some(self.players[prev].bus_name.clone());
                    self.position = None;
                    return self.sync_current_player();
                }
            }
            Message::NextPlayer => {
                if self.players.len() > 1 {
                    let idx = self.current_index().unwrap_or(0);
                    let next = (idx + 1) % self.players.len();
                    self.selected_player = Some(self.players[next].bus_name.clone());
                    self.position = None;
                    return self.sync_current_player();
                }
            }
            Message::SeekTo(seconds) => {
                let target = SignedDuration::from_secs_f32(seconds.max(0.0));
                self.position = Some(target);
                return self.update(Message::Request(MprisRequest::SetPosition(target)));
            }
            Message::SetVolume(percent) => {
                let vol = (f64::from(percent) / 100.0).clamp(0.0, 1.0);
                if vol > 0.01 {
                    self.last_nonzero_volume = Some(vol);
                }
                if let Some(status) = self.current_status_mut() {
                    status.volume = Some(vol);
                }
                return self.update(Message::Request(MprisRequest::SetVolume(vol)));
            }
            Message::ToggleMute => {
                let Some(current_vol) = self.current_status().and_then(|s| s.volume) else {
                    return Task::none();
                };
                let target = if current_vol > 0.01 {
                    self.last_nonzero_volume = Some(current_vol);
                    0.0
                } else {
                    self.last_nonzero_volume.unwrap_or(1.0)
                };
                if let Some(status) = self.current_status_mut() {
                    status.volume = Some(target);
                }
                return self.update(Message::Request(MprisRequest::SetVolume(target)));
            }
            Message::CycleRate => {
                let Some(status) = self.current_status() else {
                    return Task::none();
                };
                let current = status.rate.unwrap_or(1.0);
                let min_r = status.min_rate.unwrap_or(0.5);
                let max_r = status.max_rate.unwrap_or(2.0);
                let next_rate = RATES
                    .iter()
                    .copied()
                    .filter(|&r| r >= min_r && r <= max_r)
                    .find(|&r| r > current + 0.05)
                    .unwrap_or_else(|| {
                        RATES
                            .iter()
                            .copied()
                            .find(|&r| r >= min_r && r <= max_r)
                            .unwrap_or(1.0)
                    });
                if let Some(status) = self.current_status_mut() {
                    status.rate = Some(next_rate);
                }
                return self.update(Message::Request(MprisRequest::SetRate(next_rate)));
            }
            Message::Request(req) => {
                let Some(status) = self.current_status() else {
                    return Task::none();
                };
                let player = status.player.clone();
                let media_player = status.media_player.clone();
                let track_id = status.track_id.clone();
                let current_pos = self.position;
                let window_names: Vec<String> = [&status.desktop_entry, &status.identity]
                    .into_iter()
                    .flatten()
                    .cloned()
                    .collect();

                // Optimistically update local state for toggles
                match &req {
                    MprisRequest::SetShuffle(val) => {
                        let val = *val;
                        if let Some(s) = self.current_status_mut() {
                            s.shuffle = Some(val);
                        }
                    }
                    MprisRequest::SetLoopStatus(val) => {
                        let val = *val;
                        if let Some(s) = self.current_status_mut() {
                            s.loop_status = Some(val);
                        }
                    }
                    _ => {}
                }

                return Task::future(async move {
                    let res: Result<(), mpris2_zbus::error::Error> = match req {
                        MprisRequest::Play => player.play().await.map_err(Into::into),
                        MprisRequest::Pause => player.pause().await.map_err(Into::into),
                        MprisRequest::Next => player.next().await.map_err(Into::into),
                        MprisRequest::Previous => player.previous().await.map_err(Into::into),
                        MprisRequest::SetPosition(target) => {
                            if let Some(tid) = track_id.as_ref() {
                                player.set_position(tid, target).await
                            } else if let Some(cur) = current_pos {
                                player.seek(target - cur).await.map(|_| ())
                            } else {
                                Ok(())
                            }
                        }
                        MprisRequest::SetShuffle(val) => player.set_shuffle(val).await,
                        MprisRequest::SetLoopStatus(val) => player.set_loop_status(val).await,
                        MprisRequest::SetVolume(vol) => {
                            player.set_volume(vol).await.map_err(Into::into)
                        }
                        MprisRequest::SetRate(rate) => player.set_rate(rate).await,
                        MprisRequest::Raise => {
                            let activated = tokio::task::spawn_blocking(move || {
                                raise::activate_window(&window_names)
                            })
                            .await;
                            match activated {
                                Ok(Ok(true)) => Ok(()),
                                other => {
                                    tracing::warn!("No window activated ({other:?}), using MPRIS");
                                    media_player.raise().await.map_err(Into::into)
                                }
                            }
                        }
                    };
                    if let Err(err) = res {
                        tracing::error!("MPRIS request failed: {err}");
                    }
                    Message::RequestDone
                });
            }
            Message::RequestDone => {}
            Message::ArtLoaded(url, bytes) => {
                let is_current = self
                    .current_status()
                    .and_then(|s| s.art_url.as_deref())
                    == Some(url.as_str());
                if let (true, Some(bytes)) = (is_current, bytes) {
                    self.art = Some((url, image::Handle::from_bytes(bytes)));
                }
            }
            Message::Tick => {
                let Some(status) = self.current_status() else {
                    return Task::none();
                };
                let player = status.player.clone();
                return Task::future(async move {
                    Message::Position(player.position().await.ok().flatten())
                });
            }
            Message::Position(pos) => self.position = pos,
            Message::BtProfileUpdated(bt) => self.bt_profile = bt,
            Message::SetBtProfile(profile) => {
                if let Some(bt) = &mut self.bt_profile {
                    bt.active_profile = profile.clone();
                    let card_name = bt.card_name.clone();
                    return Task::future(async move {
                        Message::BtProfileUpdated(
                            bt_audio::set_card_profile(card_name, profile).await,
                        )
                    });
                }
            }
        }
        Task::none()
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mpris = mpris::mpris_subscription("hub-mpris").map(Message::Mpris);
        let bt = bt_audio::bt_profile_subscription().map(Message::BtProfileUpdated);
        let playing = matches!(
            self.current_status().map(|s| &s.status),
            Some(PlaybackStatus::Playing)
        );
        if playing {
            Subscription::batch([
                mpris,
                bt,
                time::every(Duration::from_secs(1)).map(|_| Message::Tick),
            ])
        } else {
            Subscription::batch([mpris, bt])
        }
    }

    fn bt_profile_switch(&self) -> Option<Element<'_, Message>> {
        let bt = self.bt_profile.as_ref()?;
        let is_a2dp = bt.is_a2dp();

        let seg = |label: &'static str, active: bool, target: String| {
            button::custom(text::caption(label))
                .padding([2, 8])
                .class(if active {
                    theme::Button::Suggested
                } else {
                    theme::Button::Text
                })
                .on_press_maybe((!active).then_some(Message::SetBtProfile(target)))
        };

        let pill = row![
            icon::from_name("audio-headphones-symbolic")
                .size(14)
                .symbolic(true),
            seg("A2DP", is_a2dp, bt.a2dp_profile.clone()),
            seg("HFP", !is_a2dp, bt.hfp_profile.clone()),
        ]
        .spacing(2)
        .align_y(Alignment::Center);

        Some(
            container(pill)
                .padding([2, 4])
                .class(theme::Container::custom(|theme| {
                    let fg: cosmic::iced::Color = theme.cosmic().on_bg_color().into();
                    cosmic::iced::widget::container::Style {
                        background: Some(cosmic::iced::Background::Color(cosmic::iced::Color {
                            a: 0.06,
                            ..fg
                        })),
                        border: cosmic::iced::Border {
                            radius: 8.0.into(),
                            width: 1.0,
                            color: cosmic::iced::Color { a: 0.12, ..fg },
                        },
                        ..Default::default()
                    }
                }))
                .into(),
        )
    }

    pub fn view(&self) -> Element<'_, Message> {
        let Some(status) = self.current_status() else {
            if let Some(bt_switch) = self.bt_profile_switch() {
                return column![
                    row![space::horizontal().width(Length::Fill), bt_switch].width(Length::Fill),
                    text::body("Insert 20 V-Bucks to continue"),
                ]
                .spacing(10)
                .width(Length::Fill)
                .into();
            }
            return text::body("Insert 20 V-Bucks to continue").into();
        };

        // 1. Top Header: Source App Badge (+ Open App action) & Multi-Player Switcher
        let app_name = status
            .identity
            .as_deref()
            .unwrap_or("Media Player");
        let app_icon_name = status
            .desktop_entry
            .as_deref()
            .unwrap_or("multimedia-player-symbolic");

        let mut badge_row = row![
            icon::from_name(app_icon_name).size(16),
            text::caption(app_name),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        if status.can_raise {
            badge_row = badge_row.push(icon::from_name("window-new-symbolic").size(14).symbolic(true));
        }

        let source_badge: Element<'_, Message> = if status.can_raise {
            button::custom(badge_row)
                .padding([4, 8])
                .class(theme::Button::Text)
                .on_press(Message::Request(MprisRequest::Raise))
                .into()
        } else {
            container(badge_row).padding([4, 8]).into()
        };

        let mut header = row![source_badge, space::horizontal().width(Length::Fill)]
            .spacing(6)
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .push_maybe(self.bt_profile_switch());

        if self.players.len() > 1 {
            let idx = self.current_index().unwrap_or(0);
            let switcher = row![
                button::icon(icon::from_name("go-previous-symbolic").size(14).symbolic(true))
                    .extra_small()
                    .class(theme::Button::AppletIcon)
                    .on_press(Message::PrevPlayer),
                text::caption(format!("{}/{}", idx + 1, self.players.len())),
                button::icon(icon::from_name("go-next-symbolic").size(14).symbolic(true))
                    .extra_small()
                    .class(theme::Button::AppletIcon)
                    .on_press(Message::NextPlayer),
            ]
            .spacing(4)
            .align_y(Alignment::Center);

            header = header.push(switcher);
        }

        // 2. Track Info & Transport Controls
        let title: &str = status.title.as_deref().unwrap_or("Some shit");

        let artists = status
            .artists
            .as_deref()
            .map(|list| list.join(", "))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Not Kanye West".to_string());

        let control = |name: &'static str, req: MprisRequest, enabled: bool| {
            button::icon(icon::from_name(name).size(20).symbolic(true))
                .extra_small()
                .class(theme::Button::AppletIcon)
                .on_press_maybe(enabled.then_some(Message::Request(req)))
        };

        let play_pause = match status.status {
            PlaybackStatus::Playing => control(
                "media-playback-pause-symbolic",
                MprisRequest::Pause,
                status.can_pause,
            ),
            _ => control(
                "media-playback-start-symbolic",
                MprisRequest::Play,
                status.can_play,
            ),
        };

        let shuffle_active = status.shuffle == Some(true);
        let shuffle_btn = button::icon(
            icon::from_name("media-playlist-shuffle-symbolic")
                .size(16)
                .symbolic(true),
        )
        .extra_small()
        .class(if shuffle_active {
            theme::Button::Suggested
        } else {
            theme::Button::AppletIcon
        })
        .on_press_maybe(
            status
                .shuffle
                .map(|cur| Message::Request(MprisRequest::SetShuffle(!cur))),
        );

        let (loop_icon, loop_active, next_loop) = match status.loop_status {
            Some(LoopStatus::None) => (
                "media-playlist-repeat-symbolic",
                false,
                Some(LoopStatus::Playlist),
            ),
            Some(LoopStatus::Playlist) => (
                "media-playlist-repeat-symbolic",
                true,
                Some(LoopStatus::Track),
            ),
            Some(LoopStatus::Track) => (
                "media-playlist-repeat-song-symbolic",
                true,
                Some(LoopStatus::None),
            ),
            None => ("media-playlist-repeat-symbolic", false, None),
        };

        let loop_btn = button::icon(icon::from_name(loop_icon).size(16).symbolic(true))
            .extra_small()
            .class(if loop_active {
                theme::Button::Suggested
            } else {
                theme::Button::AppletIcon
            })
            .on_press_maybe(
                next_loop.map(|next| Message::Request(MprisRequest::SetLoopStatus(next))),
            );

        let controls = row![
            shuffle_btn,
            control(
                "media-skip-backward-symbolic",
                MprisRequest::Previous,
                status.can_go_previous
            ),
            play_pause,
            control(
                "media-skip-forward-symbolic",
                MprisRequest::Next,
                status.can_go_next
            ),
            loop_btn,
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let cover: Element<'_, Message> = match &self.art {
            Some((_, handle)) => image(handle.clone())
                .height(112)
                .width(Length::Shrink)
                .content_fit(ContentFit::Contain)
                .expand(true)
                .border_radius([8.0; 4])
                .into(),
            None => icon::from_name("audio-x-generic-symbolic").size(112).into(),
        };

        let main_col = column![
            cover,
            column![
                text::heading(title),
                text::body(artists),
            ]
            .spacing(2)
            .align_x(Alignment::Center),
            controls,
        ]
        .align_x(Alignment::Center)
        .spacing(10)
        .width(Length::Fill);

        // 3. Interactive Seek Bar (Scrubbing), Timestamps & Playback Rate
        let rate_val = status.rate.unwrap_or(1.0);
        let rate_label = format!(
            "{}x",
            format!("{rate_val:.2}")
                .trim_end_matches('0')
                .trim_end_matches('.')
        );
        let rate_btn: Element<'_, Message> = button::custom(text::caption(rate_label))
            .padding([2, 6])
            .class(if (rate_val - 1.0).abs() > 0.01 {
                theme::Button::Suggested
            } else {
                theme::Button::Text
            })
            .on_press_maybe(status.rate.map(|_| Message::CycleRate))
            .into();

        let progress_section: Option<Element<'_, Message>> = match (self.position, status.length) {
            (Some(pos), Some(len)) if len.as_secs() > 0 => {
                let pos_secs = pos.as_secs_f32().clamp(0.0, len.as_secs_f32());
                let len_secs = len.as_secs_f32();

                let bar: Element<'_, Message> = if status.can_seek {
                    slider(0.0..=len_secs, pos_secs, Message::SeekTo)
                        .step(1.0_f32)
                        .width(Length::Fill)
                        .into()
                } else {
                    progress_bar::determinate_linear(pos_secs / len_secs)
                        .width(Length::Fill)
                        .into()
                };

                Some(
                    column![
                        bar,
                        row![
                            text::caption(fmt_time(pos)),
                            space::horizontal().width(Length::Fill),
                            rate_btn,
                            space::horizontal().width(Length::Fill),
                            text::caption(fmt_time(len)),
                        ]
                        .align_y(Alignment::Center)
                        .width(Length::Fill),
                    ]
                    .spacing(4)
                    .width(Length::Fill)
                    .into(),
                )
            }
            _ => None,
        };

        // 4. Per-Player Volume Slider
        let volume_section: Option<Element<'_, Message>> = status.volume.map(|vol| {
            let vol_pct = (vol * 100.0).clamp(0.0, 100.0) as f32;
            let vol_icon = if vol_pct <= 0.5 {
                "audio-volume-muted-symbolic"
            } else if vol_pct < 34.0 {
                "audio-volume-low-symbolic"
            } else if vol_pct < 67.0 {
                "audio-volume-medium-symbolic"
            } else {
                "audio-volume-high-symbolic"
            };

            row![
                button::icon(icon::from_name(vol_icon).size(16).symbolic(true))
                    .extra_small()
                    .class(theme::Button::AppletIcon)
                    .on_press(Message::ToggleMute),
                slider(0.0..=100.0, vol_pct, Message::SetVolume)
                    .step(1.0_f32)
                    .width(Length::Fill),
                container(text::caption(format!("{vol_pct:.0}%")))
                    .width(Length::Fixed(34.0))
                    .align_x(Alignment::End),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .into()
        });

        column![header, main_col]
            .push_maybe(progress_section)
            .push_maybe(volume_section)
            .spacing(10)
            .width(Length::Fill)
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
