use std::{
    borrow::Cow,
    collections::HashMap,
    os::{fd::RawFd, unix::io::FromRawFd},
    time::Duration,
};

use cosmic::{
    Element, Task,
    cosmic_config::{self, CosmicConfigEntry},
    font,
    iced::{
        Alignment, Background, Border, Color, Length, Subscription,
        futures::{self, StreamExt, future},
        stream,
        widget::rich_text,
    },
    theme,
    widget::{button, column, container, divider, icon, row, scrollable, space, text, toggler},
};
use cosmic_notifications_config::NotificationsConfig;
use cosmic_notifications_util::{ActionId, Image, Notification, markup};
use futures_util::SinkExt;
use tracing::{error, info, warn};
use zbus::{Connection, connection::Builder, proxy};

const MAX_GROUP_NOTIFICATIONS: usize = 50;

#[derive(Debug, Clone)]
pub enum Message {
    ToggleDoNotDisturb(bool),
    NotificationEvent(NotificationsEvent),
    Config(NotificationsConfig),
    DbusEvent(DbusEvent),
    Dismiss(u32),
    ClearAll(Option<String>),
    ToggleGroup(String),
    Activate(u32),
}

#[derive(Debug, Clone)]
pub enum NotificationsEvent {
    Proxy(NotificationsAppletProxy<'static>),
    Notification(Notification),
}

#[derive(Debug, Clone)]
pub enum DbusEvent {
    Proxy(FreedesktopNotificationsProxy<'static>),
    Close(u32),
    Closed(u32),
}

pub struct Notices {
    config: NotificationsConfig,
    config_helper: Option<cosmic_config::Config>,
    do_not_disturb: bool,
    notifications: Vec<(String, Vec<Notification>)>,
    expanded_groups: HashMap<String, bool>,
    dbus_sender: Option<futures::channel::mpsc::Sender<DbusInput>>,
    proxy: Option<NotificationsAppletProxy<'static>>,
}

impl Default for Notices {
    fn default() -> Self {
        let (config, config_helper) = match cosmic_config::Config::new(
            cosmic_notifications_config::ID,
            NotificationsConfig::VERSION,
        ) {
            Ok(helper) => {
                let config = match NotificationsConfig::get_entry(&helper) {
                    Ok(c) => c,
                    Err((errs, c)) => {
                        for err in errs {
                            error!(?err, "Error loading notifications config");
                        }
                        c
                    }
                };
                (config, Some(helper))
            }
            Err(err) => {
                error!(?err, "Failed to create notifications config helper");
                (NotificationsConfig::default(), None)
            }
        };
        let do_not_disturb = config.do_not_disturb;
        Self {
            config,
            config_helper,
            do_not_disturb,
            notifications: Vec::new(),
            expanded_groups: HashMap::new(),
            dbus_sender: None,
            proxy: None,
        }
    }
}

impl Notices {
    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::ToggleDoNotDisturb(dnd) => {
                self.do_not_disturb = dnd;
                self.config.do_not_disturb = dnd;
                if let Some(helper) = &self.config_helper {
                    if let Err(err) = self.config.write_entry(helper) {
                        error!(?err, "Failed to set do-not-disturb");
                    }
                }
            }
            Message::Config(config) => {
                self.config = config;
                self.do_not_disturb = self.config.do_not_disturb;
            }
            Message::NotificationEvent(event) => match event {
                NotificationsEvent::Proxy(proxy) => {
                    self.proxy = Some(proxy);
                }
                NotificationsEvent::Notification(n) => {
                    if let Some((app, notifications)) = self
                        .notifications
                        .iter_mut()
                        .find(|(_, list)| list.iter().any(|notif| notif.app_name == n.app_name))
                    {
                        if let Some(existing) = notifications.iter_mut().find(|notif| n.id == notif.id)
                        {
                            *existing = n;
                        } else {
                            notifications.push(n);
                            notifications.sort_by_key(|n| std::cmp::Reverse(n.id));
                            notifications.truncate(MAX_GROUP_NOTIFICATIONS);
                        }
                        let (app, notifications) =
                            (std::mem::take(app), std::mem::take(notifications));
                        self.notifications.retain(|(a, _)| !a.is_empty());
                        self.notifications.push((app, notifications));
                    } else {
                        self.notifications.push((n.app_name.clone(), vec![n]));
                    }
                }
            },
            Message::DbusEvent(e) => match e {
                DbusEvent::Proxy(tx) => {
                    let (sender, mut rx) = futures::channel::mpsc::channel(100);
                    self.dbus_sender = Some(sender);
                    return Task::stream(stream::channel(
                        100,
                        move |mut _output: futures::channel::mpsc::Sender<Message>| async move {
                            while let Some(next) = rx.next().await {
                                match next {
                                    DbusInput::Dismiss(id) => {
                                        if let Err(err) = tx.close_notification(id).await {
                                            error!("Failed to close notification: {:?}", err);
                                        }
                                    }
                                }
                            }
                        },
                    ));
                }
                DbusEvent::Close(id) => {
                    if let Some(mut sender) = self.dbus_sender.clone() {
                        tokio::spawn(async move {
                            let _ = sender.send(DbusInput::Dismiss(id)).await;
                        });
                    }
                }
                DbusEvent::Closed(id) => {
                    let mut remove_group = None;
                    for (app, list) in &mut self.notifications {
                        if let Some(i) = list.iter().position(|n| n.id == id) {
                            list.remove(i);
                            if list.is_empty() {
                                remove_group = Some(app.clone());
                            }
                            break;
                        }
                    }
                    if let Some(app) = remove_group {
                        self.expanded_groups.remove(&app);
                        if let Some(pos) = self.notifications.iter().position(|(a, _)| a == &app) {
                            self.notifications.remove(pos);
                        }
                    }
                }
            },
            Message::Dismiss(id) => {
                for (_, list) in &mut self.notifications {
                    if let Some(i) = list.iter().position(|n| n.id == id) {
                        list.remove(i);
                        break;
                    }
                }
                self.notifications.retain(|(app, list)| {
                    if list.is_empty() {
                        self.expanded_groups.remove(app);
                        false
                    } else {
                        true
                    }
                });
                return self.update(Message::DbusEvent(DbusEvent::Close(id)));
            }
            Message::ClearAll(maybe_app) => {
                if let Some(app) = maybe_app {
                    if let Some(pos) = self.notifications.iter().position(|(a, _)| a == &app) {
                        let (_, list) = self.notifications.remove(pos);
                        self.expanded_groups.remove(&app);
                        return Task::batch(
                            list.into_iter()
                                .map(|n| self.update(Message::DbusEvent(DbusEvent::Close(n.id)))),
                        );
                    }
                } else {
                    self.expanded_groups.clear();
                    let all_ids: Vec<u32> = self
                        .notifications
                        .drain(..)
                        .flat_map(|(_, list)| list.into_iter().map(|n| n.id))
                        .collect();
                    return Task::batch(
                        all_ids
                            .into_iter()
                            .map(|id| self.update(Message::DbusEvent(DbusEvent::Close(id)))),
                    );
                }
            }
            Message::ToggleGroup(app) => {
                let expanded = self.expanded_groups.entry(app).or_insert(false);
                *expanded = !*expanded;
            }
            Message::Activate(id) => {
                let maybe_action = self
                    .notifications
                    .iter()
                    .flat_map(|(_, list)| list.iter())
                    .find(|n| n.id == id)
                    .and_then(|n| {
                        if n.actions.iter().any(|a| matches!(a.0, ActionId::Default)) {
                            Some(ActionId::Default.to_string())
                        } else {
                            n.actions.first().map(|a| a.0.to_string())
                        }
                    });

                let dismiss_task = self.update(Message::Dismiss(id));
                if let (Some(action), Some(proxy)) = (maybe_action, self.proxy.clone()) {
                    tokio::spawn(async move {
                        info!("Invoking action '{}' for notification {}", action, id);
                        if let Err(err) = proxy.invoke_action(id, action).await {
                            error!("Failed to invoke action for notification {}: {}", id, err);
                        }
                    });
                }
                return dismiss_task;
            }
        }
        Task::none()
    }

    pub fn view(&self) -> Element<'_, Message> {
        let dnd_icon = icon::from_name(if self.do_not_disturb {
            "cosmic-applet-notification-disabled-symbolic"
        } else {
            "cosmic-applet-notification-symbolic"
        })
        .size(16)
        .symbolic(true);

        let dnd_row = row![
            dnd_icon,
            text::body("Do Not Disturb"),
            toggler(self.do_not_disturb)
                .on_toggle(Message::ToggleDoNotDisturb)
                .size(18.0),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let clear_all_btn: Element<'_, Message> = if !self.notifications.is_empty() {
            button::custom(text::caption("Clear all"))
                .padding([4, 10])
                .class(theme::Button::Standard)
                .on_press(Message::ClearAll(None))
                .into()
        } else {
            space::horizontal().width(Length::Shrink).into()
        };

        let header = row![
            dnd_row,
            space::horizontal().width(Length::Fill),
            clear_all_btn,
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill);

        let body: Element<'_, Message> = if self.notifications.is_empty() {
            let empty_icon = icon::from_name(if self.do_not_disturb {
                "cosmic-applet-notification-disabled-symbolic"
            } else {
                "cosmic-applet-notification-symbolic"
            })
            .size(40)
            .symbolic(true);

            let empty_title = if self.do_not_disturb {
                "Do Not Disturb enabled"
            } else {
                "No notifications"
            };

            let empty_sub = if self.do_not_disturb {
                "Alerts and banners are silenced"
            } else {
                "You're all caught up"
            };

            container(
                column![
                    empty_icon,
                    text::body(empty_title).font(font::bold()),
                    text::caption(empty_sub),
                ]
                .spacing(6)
                .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
        } else {
            let mut groups_col = column::with_capacity(self.notifications.len())
                .spacing(8)
                .width(Length::Fill);

            for (app, list) in self.notifications.iter().rev() {
                if list.is_empty() {
                    continue;
                }
                let is_expanded = self.expanded_groups.get(app).copied().unwrap_or(false);
                let count = list.len();

                if count == 1 || !is_expanded {
                    let first = &list[0];
                    groups_col = groups_col.push(self.render_notification_card(
                        app,
                        first,
                        if count > 1 { Some(count - 1) } else { None },
                        false,
                    ));
                } else {
                    // Expanded group header + individual cards
                    let group_header = row![
                        Self::notif_icon(&list[0]).size(16),
                        text::caption(Self::display_app_name(app)).font(font::bold()),
                        space::horizontal().width(Length::Fill),
                        button::custom(text::caption("Show less"))
                            .padding([2, 8])
                            .class(theme::Button::Text)
                            .on_press(Message::ToggleGroup(app.clone())),
                        button::custom(
                            icon::from_name("window-close-symbolic")
                                .size(14)
                                .symbolic(true),
                        )
                        .padding(4)
                        .class(theme::Button::Icon)
                        .on_press(Message::ClearAll(Some(app.clone()))),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center)
                    .width(Length::Fill);

                    let mut expanded_col = column::with_capacity(count + 1)
                        .spacing(6)
                        .width(Length::Fill)
                        .push(group_header);

                    for notif in list {
                        expanded_col = expanded_col.push(self.render_notification_card(
                            app,
                            notif,
                            None,
                            true,
                        ));
                    }

                    let group_container = container(expanded_col)
                        .width(Length::Fill)
                        .padding(8)
                        .class(theme::Container::custom(|theme| {
                            let cosmic = theme.cosmic();
                            let fg: Color = cosmic.on_bg_color().into();
                            cosmic::iced::widget::container::Style {
                                background: Some(Background::Color(Color {
                                    a: 0.03,
                                    ..fg
                                })),
                                border: Border {
                                    radius: 12.0.into(),
                                    width: 1.0,
                                    color: Color {
                                        a: 0.08,
                                        ..fg
                                    },
                                },
                                ..Default::default()
                            }
                        }));

                    groups_col = groups_col.push(group_container);
                }
            }

            scrollable(groups_col)
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        };

        column![
            header,
            divider::horizontal::light(),
            body,
        ]
        .spacing(10)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn render_notification_card<'a>(
        &self,
        app: &'a str,
        notif: &'a Notification,
        more_count: Option<usize>,
        in_expanded_group: bool,
    ) -> Element<'a, Message> {
        let app_icon = Self::notif_icon(notif).size(16);
        let app_label = text::caption(Self::display_app_name(app)).font(font::bold());
        let time_label = text::caption(Self::relative_time(notif));

        let badge_el: Element<'a, Message> = if let Some(extra) = more_count {
            button::custom(text::caption(format!("+{extra}")).font(font::bold()))
                .padding([2, 8])
                .class(theme::Button::Standard)
                .on_press(Message::ToggleGroup(app.to_string()))
                .into()
        } else {
            space::horizontal().width(Length::Shrink).into()
        };

        let dismiss_btn = button::custom(
            icon::from_name("window-close-symbolic")
                .size(14)
                .symbolic(true),
        )
        .padding(4)
        .class(theme::Button::Icon)
        .on_press(Message::Dismiss(notif.id));

        let top_row = row![
            app_icon,
            app_label,
            space::horizontal().width(Length::Fill),
            time_label,
            badge_el,
            dismiss_btn,
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .width(Length::Fill);

        let summary_el = text::body(notif.summary.lines().next().unwrap_or_default())
            .font(font::bold())
            .width(Length::Fill);

        let mut content_col = column![top_row, summary_el]
            .spacing(4)
            .width(Length::Fill);

        if !notif.body.trim().is_empty() {
            let body_el = container(
                Element::from(
                    rich_text(markup::html_to_spans(&notif.body))
                        .size(12.0)
                        .width(Length::Fill),
                ),
            )
            .max_height(80)
            .width(Length::Fill);
            content_col = content_col.push(body_el);
        }

        let card_body = button::custom(content_col)
            .width(Length::Fill)
            .padding([10, 12])
            .class(theme::Button::Text)
            .on_press(if more_count.is_some() {
                Message::ToggleGroup(app.to_string())
            } else {
                Message::Activate(notif.id)
            });

        container(card_body)
            .width(Length::Fill)
            .class(theme::Container::custom(move |theme| {
                let cosmic = theme.cosmic();
                let fg: Color = cosmic.on_bg_color().into();
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(Color {
                        a: if in_expanded_group { 0.05 } else { 0.06 },
                        ..fg
                    })),
                    border: Border {
                        radius: 10.0.into(),
                        width: 1.0,
                        color: Color {
                            a: 0.12,
                            ..fg
                        },
                    },
                    ..Default::default()
                }
            }))
            .into()
    }

    fn display_app_name(app: &str) -> Cow<'_, str> {
        if app.trim().is_empty() {
            Cow::Borrowed("Application")
        } else {
            Cow::Borrowed(app)
        }
    }

    fn notif_icon(notif: &Notification) -> cosmic::widget::Icon {
        if let Some(ic) = notif.notification_icon() {
            ic
        } else if !notif.app_icon.is_empty() {
            if let Some(path) = url::Url::parse(&notif.app_icon)
                .ok()
                .and_then(|u| u.to_file_path().ok())
            {
                icon::icon(icon::from_path(path))
            } else {
                icon::from_name(notif.app_icon.as_str()).symbolic(true).into()
            }
        } else if let Some(img) = notif.image().cloned() {
            match img {
                Image::File(p) => icon::icon(icon::from_path(p)),
                Image::Name(name) => icon::from_name(name).into(),
                Image::Data {
                    width,
                    height,
                    data,
                } => icon::icon(icon::from_raster_pixels(width, height, data)),
            }
        } else {
            icon::from_name("cosmic-applet-notification-symbolic")
                .symbolic(true)
                .into()
        }
    }

    fn relative_time(n: &Notification) -> String {
        if let Some(dur) = n.duration_since() {
            let secs = dur.as_secs();
            if secs < 60 {
                "Just now".to_string()
            } else if secs < 3600 {
                format!("{}m ago", secs / 60)
            } else if secs < 86400 {
                format!("{}h ago", secs / 3600)
            } else {
                format!("{}d ago", secs / 86400)
            }
        } else {
            String::new()
        }
    }

    pub fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            cosmic_config::config_subscription::<_, NotificationsConfig>(
                "notices-config-sub",
                cosmic_notifications_config::ID.into(),
                NotificationsConfig::VERSION,
            )
            .map(|update| {
                if !update.errors.is_empty() {
                    error!(?update.errors, "Error updating notifications config");
                }
                Message::Config(update.config)
            }),
            notifications_conn().map(Message::NotificationEvent),
            dbus_sub().map(Message::DbusEvent),
        ])
    }
}

// --- Notifications Applet p2p Socket Subscription ---

#[proxy(
    default_service = "com.system76.NotificationsApplet",
    interface = "com.system76.NotificationsApplet",
    default_path = "/com/system76/NotificationsApplet"
)]
pub trait NotificationsApplet {
    #[zbus(signal)]
    fn notify(
        &self,
        app_name: &str,
        id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: Vec<&str>,
        hints: HashMap<&str, zbus::zvariant::Value<'_>>,
        expire_timeout: i32,
    ) -> zbus::Result<()>;

    fn invoke_action(&self, id: u32, action: String) -> zbus::Result<()>;
}

enum AppletConnState {
    Start,
    Waiting(Connection, NotificationsAppletProxy<'static>, NotifyStream),
    Unavailable,
}

fn notifications_conn() -> Subscription<NotificationsEvent> {
    struct AppletConnSub;
    Subscription::run_with(std::any::TypeId::of::<AppletConnSub>(), |_| {
        stream::channel(
            50,
            move |mut output: futures::channel::mpsc::Sender<NotificationsEvent>| async move {
                let mut state = AppletConnState::Start;

                loop {
                    match &mut state {
                        AppletConnState::Start => {
                            match setup_applet_proxy().await {
                                Ok((conn, proxy, s)) => {
                                    let _ = output.send(NotificationsEvent::Proxy(proxy.clone())).await;
                                    state = AppletConnState::Waiting(conn, proxy, s);
                                }
                                Err(err) => {
                                    warn!("Notifications applet socket not available: {:?}", err);
                                    state = AppletConnState::Unavailable;
                                }
                            }
                        }
                        AppletConnState::Waiting(_conn, _proxy, s) => {
                            match s.next().await {
                                Some(msg) => match msg.args() {
                                    Ok(args) => {
                                        let notification = Notification::new(
                                            args.app_name,
                                            args.id,
                                            args.app_icon,
                                            args.summary,
                                            args.body,
                                            args.actions,
                                            args.hints,
                                            args.expire_timeout,
                                        );
                                        let _ = output
                                            .send(NotificationsEvent::Notification(notification))
                                            .await;
                                    }
                                    Err(err) => {
                                        warn!("Failed to parse notification signal args: {:?}", err);
                                    }
                                },
                                None => {
                                    warn!("Notifications applet stream closed");
                                    state = AppletConnState::Unavailable;
                                }
                            }
                        }
                        AppletConnState::Unavailable => {
                            future::pending::<()>().await;
                        }
                    }
                }
            },
        )
    })
}

async fn setup_applet_proxy() -> anyhow::Result<(
    Connection,
    NotificationsAppletProxy<'static>,
    NotifyStream,
)> {
    let fd_str = std::env::var("COSMIC_NOTIFICATIONS")?;
    let raw_fd = fd_str.parse::<RawFd>()?;

    let std_stream = unsafe { std::os::unix::net::UnixStream::from_raw_fd(raw_fd) };
    std_stream.set_nonblocking(true)?;
    let unix_stream = tokio::net::UnixStream::from_std(std_stream)?;
    let conn = Builder::socket(unix_stream).p2p().build().await?;

    let proxy = NotificationsAppletProxy::new(&conn).await?;

    let mut fail_count: u8 = 0;
    let s = loop {
        match proxy.receive_notify().await {
            Ok(s) => break s,
            Err(err) => {
                fail_count = fail_count.saturating_add(1);
                if fail_count > 5 {
                    anyhow::bail!("Failed to receive notification events: {:?}", err);
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    };
    Ok((conn, proxy, s))
}

// --- Freedesktop Notifications Session D-Bus Subscription ---

#[proxy(
    default_service = "org.freedesktop.Notifications",
    interface = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications"
)]
pub trait FreedesktopNotifications {
    fn close_notification(&self, id: u32) -> zbus::Result<()>;

    fn get_capabilities(&self) -> zbus::Result<Vec<String>>;

    fn get_server_information(&self) -> zbus::Result<(String, String, String, String)>;

    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: &[&str],
        hints: HashMap<&str, zbus::zvariant::Value<'_>>,
        expire_timeout: i32,
    ) -> zbus::Result<u32>;

    #[zbus(signal)]
    fn notification_closed(&self, id: u32, reason: u32) -> zbus::Result<()>;

    #[zbus(signal)]
    fn action_invoked(&self, id: u32, action_key: &str) -> zbus::Result<()>;
}

#[derive(Debug)]
enum DbusState {
    Init,
    Waiting(Connection, NotificationClosedStream),
    Finished,
}

#[derive(Debug, Clone, Copy)]
pub enum DbusInput {
    Dismiss(u32),
}

fn dbus_sub() -> Subscription<DbusEvent> {
    struct DbusSub;
    Subscription::run_with(std::any::TypeId::of::<DbusSub>(), |_| {
        futures::stream::unfold(DbusState::Init, |state| async move {
            match state {
                DbusState::Init => Some(
                    init_dbus()
                        .await
                        .inspect_err(|err| {
                            error!("Failed to connect to org.freedesktop.Notifications: {:?}", err);
                        })
                        .unwrap_or((None, DbusState::Finished)),
                ),
                DbusState::Waiting(conn, mut s) => match s.next().await {
                    Some(msg) => match msg.args() {
                        Ok(args) => Some((
                            Some(DbusEvent::Closed(args.id)),
                            DbusState::Waiting(conn, s),
                        )),
                        Err(err) => {
                            warn!("Failed to read NotificationClosed args: {:?}", err);
                            Some((None, DbusState::Waiting(conn, s)))
                        }
                    },
                    None => Some((None, DbusState::Finished)),
                },
                DbusState::Finished => {
                    let () = future::pending().await;
                    None
                }
            }
        })
        .filter_map(future::ready)
    })
}

async fn init_dbus() -> anyhow::Result<(Option<DbusEvent>, DbusState)> {
    let conn = Connection::session().await?;
    let proxy = FreedesktopNotificationsProxy::new(&conn).await?;
    let s = proxy.receive_notification_closed().await?;
    Ok((Some(DbusEvent::Proxy(proxy)), DbusState::Waiting(conn, s)))
}
