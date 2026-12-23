// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

use std::{borrow::Cow, fmt::Debug, hash::Hash, path::PathBuf};

use cosmic::{
    iced::futures::{self, SinkExt, StreamExt},
    iced::{self, Subscription, stream},
};
use jiff_mpris::SignedDuration;
use mpris2_zbus::{
    enumerator,
    media_player::MediaPlayer,
    player::{LoopStatus, PlaybackStatus, Player},
    track::TrackId,
};
use tokio::join;
use urlencoding::decode;
use zbus::{
    Connection, Variant,
    names::{BusName, OwnedBusName},
};

#[derive(Clone, Debug)]
pub struct PlayerStatus {
    pub bus_name: OwnedBusName,
    pub player: Player,
    pub media_player: MediaPlayer,
    pub identity: Option<String>,
    pub desktop_entry: Option<String>,
    pub can_raise: bool,
    pub icon: Option<PathBuf>,
    pub art_url: Option<String>,
    pub track_id: Option<TrackId>,
    pub title: Option<Cow<'static, str>>,
    pub artists: Option<Vec<Cow<'static, str>>>,
    pub status: PlaybackStatus,
    pub can_control: bool,
    pub can_pause: bool,
    pub can_play: bool,
    pub can_go_previous: bool,
    pub can_go_next: bool,
    pub can_seek: bool,
    pub shuffle: Option<bool>,
    pub loop_status: Option<LoopStatus>,
    pub volume: Option<f64>,
    pub rate: Option<f64>,
    pub min_rate: Option<f64>,
    pub max_rate: Option<f64>,
    pub length: Option<SignedDuration>,
}

impl PlayerStatus {
    async fn new(mpris_player: &MprisPlayer) -> Option<Self> {
        let player = mpris_player.player.clone();
        let media_player = mpris_player.media_player.clone();
        let bus_name = OwnedBusName::from(player.inner().destination().clone());

        let metadata = player.metadata().await.ok()?;
        let pathname = metadata.url().unwrap_or_default();
        let pathbuf = PathBuf::from(pathname);

        let title = metadata
            .title()
            .or(pathbuf
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| decode(s).map_or(None, |s| Some(s.into_owned()))))
            .map(Cow::from);
        let artists = metadata
            .artists()
            .map(|a| a.into_iter().map(Cow::from).collect::<Vec<_>>());
        let length = metadata.length();
        let track_id = metadata
            .track_id()
            .and_then(|path| TrackId::try_from(Variant::from(path)).ok());
        let art_url = metadata.art_url();
        let icon = metadata
            .art_url()
            .and_then(|u| url::Url::parse(&u).ok())
            .and_then(|u| {
                if u.scheme() == "file" {
                    u.to_file_path().ok()
                } else {
                    None
                }
            });

        let (
            identity,
            desktop_entry,
            can_raise,
            playback_status,
            can_control,
            can_pause,
            can_play,
            can_go_previous,
            can_go_next,
            can_seek,
            shuffle,
            loop_status,
            volume,
            rate,
            min_rate,
            max_rate,
        ) = join!(
            media_player.identity(),
            media_player.desktop_entry(),
            media_player.can_raise(),
            player.playback_status(),
            player.can_control(),
            player.can_pause(),
            player.can_play(),
            player.can_go_previous(),
            player.can_go_next(),
            player.can_seek(),
            player.shuffle(),
            player.loop_status(),
            player.volume(),
            player.rate(),
            player.minimum_rate(),
            player.maximum_rate(),
        );

        Some(Self {
            bus_name,
            player,
            media_player,
            identity: identity.ok().filter(|s| !s.is_empty()),
            desktop_entry: desktop_entry.ok().filter(|s| !s.is_empty()),
            can_raise: can_raise.unwrap_or_default(),
            icon,
            art_url,
            track_id,
            title,
            artists,
            status: playback_status.unwrap_or(PlaybackStatus::Stopped),
            can_control: can_control.unwrap_or_default(),
            can_pause: can_pause.unwrap_or_default(),
            can_play: can_play.unwrap_or_default(),
            can_go_previous: can_go_previous.unwrap_or_default(),
            can_go_next: can_go_next.unwrap_or_default(),
            can_seek: can_seek.unwrap_or_default(),
            shuffle: shuffle.ok().flatten(),
            loop_status: loop_status.ok().flatten(),
            volume: volume.ok(),
            rate: rate.ok().flatten(),
            min_rate: min_rate.ok().flatten(),
            max_rate: max_rate.ok().flatten(),
            length,
        })
    }
}

pub fn mpris_subscription<I: 'static + Hash + Copy + Send + Sync + Debug>(
    id: I,
) -> iced::Subscription<MprisUpdate> {
    Subscription::run_with(id, |_| {
        stream::channel(50, move |mut output| async move {
            run(&mut output).await;
            let _ = output.send(MprisUpdate::Finished).await;
            futures::future::pending().await
        })
    })
}

#[derive(Clone, Debug)]
struct MprisPlayer {
    player: Player,
    media_player: MediaPlayer,
}

impl MprisPlayer {
    async fn new(conn: &Connection, name: OwnedBusName) -> mpris2_zbus::error::Result<Self> {
        let player = mpris2_zbus::bindings::player::PlayerProxy::builder(conn)
            .destination(name.clone())
            .uncached_properties(&["Position"])
            .build()
            .await
            .map(Player::from)?;
        Ok(Self {
            player,
            media_player: MediaPlayer::new(conn, name).await?,
        })
    }

    fn name(&self) -> &BusName<'_> {
        self.player.inner().destination()
    }
}

#[derive(Clone, Debug)]
pub enum MprisUpdate {
    Setup,
    Players {
        list: Vec<PlayerStatus>,
        active: Option<OwnedBusName>,
    },
    Finished,
}

#[derive(Clone, Debug)]
pub enum MprisRequest {
    Play,
    Pause,
    Next,
    Previous,
    SetPosition(SignedDuration),
    SetShuffle(bool),
    SetLoopStatus(LoopStatus),
    SetVolume(f64),
    SetRate(f64),
    Raise,
}

struct State {
    conn: Connection,
    enumerator_stream:
        Box<dyn futures::Stream<Item = zbus::Result<enumerator::Event>> + Unpin + Send>,
    players: Vec<MprisPlayer>,
    player_streams: futures::stream::SelectAll<Box<dyn futures::Stream<Item = ()> + Unpin + Send>>,
}

/// Drops the players that only mirror another one.
fn filter_duplicate_players(players: &mut Vec<MprisPlayer>) {
    // playerctld is a proxy for the most recently active player
    players.retain(|e| e.name() != "org.mpris.MediaPlayer2.playerctld");

    if players
        .iter()
        .any(|e| e.name() == "org.mpris.MediaPlayer2.plasma-browser-integration")
    {
        players.retain(|e| !e.name().starts_with("org.mpris.MediaPlayer2.firefox."));
    }
}

impl State {
    async fn new() -> Result<Self, zbus::Error> {
        let conn = Connection::session().await?;

        let enumerator = enumerator::Enumerator::new(&conn).await?;
        let enumerator_stream = enumerator.receive_changes().await?;

        let player_names = enumerator.players().await?;
        let mut players = Vec::with_capacity(player_names.len());
        for name in player_names {
            match MprisPlayer::new(&conn, name).await {
                Ok(player) => {
                    players.push(player);
                }
                Err(err) => {
                    tracing::error!("Failed to add player: {}", err);
                }
            }
        }
        filter_duplicate_players(&mut players);

        // pre-sort by path so that the player list order stays consistent
        players.sort_unstable_by(|a, b| a.name().cmp(b.name()));

        let mut state = Self {
            conn,
            enumerator_stream: Box::new(enumerator_stream),
            players,
            player_streams: futures::stream::select_all([]),
        };
        state.update_player_streams().await;
        Ok(state)
    }

    async fn add_player(&mut self, name: OwnedBusName) {
        let player = match MprisPlayer::new(&self.conn, name).await {
            Ok(player) => player,
            Err(err) => {
                tracing::error!("Failed to add player: {}", err);
                return;
            }
        };
        self.players.push(player);
        filter_duplicate_players(&mut self.players);
        self.players.sort_by(|a, b| a.name().cmp(b.name()));
        self.update_player_streams().await;
    }

    async fn remove_player(&mut self, name: OwnedBusName) {
        if let Some(idx) = self.players.iter().position(|p| p.name() == &name) {
            self.players.remove(idx);
        }
        self.update_player_streams().await;
    }

    async fn update_player_streams(&mut self) {
        let mut listeners: Vec<Box<dyn futures::Stream<Item = ()> + Unpin + Send>> = Vec::new();
        for p in &self.players {
            let controls_changed = futures::stream::select_all([
                p.player.receive_can_pause_changed().await,
                p.player.receive_can_play_changed().await,
                p.player.receive_can_go_previous_changed().await,
                p.player.receive_can_go_next_changed().await,
                p.player.receive_can_seek_changed().await,
                p.player.receive_shuffle_changed().await,
            ]);
            let strings_changed = futures::stream::select_all([
                p.player.receive_playback_status_changed().await,
                p.player.receive_loop_status_changed().await,
            ]);
            let floats_changed = futures::stream::select_all([
                p.player.receive_volume_changed().await,
                p.player.receive_rate_changed().await,
            ]);
            let metadata_changed = p.player.receive_metadata_changed().await;

            listeners.push(Box::new(controls_changed.map(|_| ())));
            listeners.push(Box::new(strings_changed.map(|_| ())));
            listeners.push(Box::new(floats_changed.map(|_| ())));
            listeners.push(Box::new(metadata_changed.map(|_| ())));
            if let Ok(seeked) = p.player.receive_seeked().await {
                listeners.push(Box::new(seeked.map(|_| ())));
            }
        }
        self.player_streams = futures::stream::select_all(listeners);
    }
}

async fn collect_statuses(players: &[MprisPlayer]) -> (Vec<PlayerStatus>, Option<OwnedBusName>) {
    let active = find_active(players)
        .await
        .map(|p| OwnedBusName::from(p.name().clone()));
    let mut list = Vec::with_capacity(players.len());
    for p in players {
        if let Some(status) = PlayerStatus::new(p).await {
            list.push(status);
        }
    }
    (list, active)
}

async fn run(output: &mut futures::channel::mpsc::Sender<MprisUpdate>) {
    let mut state = match State::new().await {
        Ok(state) => state,
        Err(err) => {
            tracing::error!("Failed to monitor for mpris clients: {}", err);
            return;
        }
    };

    loop {
        let (list, active) = collect_statuses(&state.players).await;
        if list.is_empty() {
            let _ = output.send(MprisUpdate::Setup).await;
        } else {
            let _ = output.send(MprisUpdate::Players { list, active }).await;
        }

        tokio::select! {
            event = state.enumerator_stream.next() => {
                match event {
                    Some(Ok(enumerator::Event::Add(name))) => state.add_player(name).await,
                    Some(Ok(enumerator::Event::Remove(name))) => state.remove_player(name).await,
                    Some(Err(err)) => {
                        tracing::error!("Error listening for mpris clients: {:?}", err);
                        return;
                    }
                    None => {}
                }
            }
            _ = state.player_streams.next(), if !state.players.is_empty() => {},
        }
    }
}

async fn find_active<'a>(players: &'a [MprisPlayer]) -> Option<&'a MprisPlayer> {
    let mut best = (0, None::<&'a MprisPlayer>);
    let eval = |p: Player| async move {
        let v = {
            let status = p.playback_status().await;

            match status {
                Ok(mpris2_zbus::player::PlaybackStatus::Playing) => 100,
                Ok(mpris2_zbus::player::PlaybackStatus::Paused) => 10,
                _ => return 0,
            }
        };

        v + p.metadata().await.is_ok() as i32
    };

    for p in players {
        let v = eval(p.player.clone()).await;
        if v > best.0 {
            best = (v, Some(p));
        }
    }

    best.1
}
