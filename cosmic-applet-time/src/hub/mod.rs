use cosmic::{
    Element, Task, font,
    iced::{Alignment, Background, Length, Subscription},
    theme,
    widget::{button, column, container, row, space, text},
};

mod bt_audio;
mod media;
mod mpris;
mod notices;
mod raise;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Player,
    Notices,
    Tasks,
    Events,
}

impl Tab {
    const ALL: [Self; 4] = [
        Self::Player,
        Self::Notices,
        Self::Tasks,
        Self::Events,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Player => "Player",
            Self::Notices => "Notices",
            Self::Tasks => "Tasks",
            Self::Events => "Events",
        }
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    Media(media::Message),
    Notices(notices::Message),
    SelectTab(Tab),
}

#[derive(Default)]
pub struct Hub {
    tab: Tab,
    media: media::Media,
    notices: notices::Notices,
}

impl Hub {
    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Media(msg) => self.media.update(msg).map(Message::Media),
            Message::Notices(msg) => self.notices.update(msg).map(Message::Notices),
            Message::SelectTab(tab) => {
                self.tab = tab;
                Task::none()
            }
        }
    }

    pub fn view(&self) -> Element<'_, Message> {
        let content: Element<'_, Message> = match self.tab {
            Tab::Player => self.media.view().map(Message::Media),
            Tab::Notices => self.notices.view().map(Message::Notices),
            Tab::Tasks | Tab::Events => space::horizontal().into(),
        };

        let tabs = row::with_children(
            Tab::ALL
                .into_iter()
                .map(|tab| {
                    let is_active = self.tab == tab;

                    let top_border = container(space::horizontal().width(Length::Fill))
                        .width(Length::Fill)
                        .height(Length::Fixed(2.0))
                        .class(theme::Container::custom(move |theme| {
                            let color = if is_active {
                                theme.cosmic().accent_color().into()
                            } else {
                                theme.current_container().component.divider.into()
                            };
                            cosmic::iced::widget::container::Style {
                                background: Some(Background::Color(color)),
                                ..Default::default()
                            }
                        }));

                    let label = text::body(tab.title()).font(if is_active {
                        font::bold()
                    } else {
                        font::default()
                    });

                    column![
                        top_border,
                        button::custom(
                            container(label)
                                .width(Length::Fill)
                                .align_x(Alignment::Center),
                        )
                        .width(Length::Fill)
                        .padding([8, 4])
                        .class(theme::Button::Text)
                        .on_press(Message::SelectTab(tab)),
                    ]
                    .width(Length::FillPortion(1))
                    .into()
                }),
        )
        .width(Length::Fill);

        column![
            container(content)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(20)
                .align_x(Alignment::Center)
                .align_y(Alignment::Start),
            container(tabs).width(Length::Fill).padding([8, 12]),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    pub fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            self.media.subscription().map(Message::Media),
            self.notices.subscription().map(Message::Notices),
        ])
    }
}
