// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

mod localize;
mod subscriptions;

use cosmic::{
    Element, Task, app,
    applet::token::subscription::TokenUpdate,
    cosmic_config::{Config, CosmicConfigEntry},
    cosmic_theme::Spacing,
    iced::{
        Alignment, Background, Border, Color, Gradient, Length, Limits, Radians, Shadow,
        Subscription, Vector,
        advanced::text::Ellipsize,
        gradient::Linear,
        platform_specific::shell::wayland::commands::popup::destroy_popup,
        widget::{column, mouse_area, rich_text, row, space},
        window,
    },
    surface, theme,
    widget::{
        self, button, container, determinate_linear, icon, scrollable, text, text_input,
    },
};

use cosmic::iced::futures::executor::block_on;

use cosmic_notifications_config::NotificationsConfig;
use cosmic_notifications_util::{
    ActionId, AppInfo, AppletState, Image, Notification, NotificationRecord, markup,
};
use std::{
    borrow::Cow,
    collections::HashMap,
    time::SystemTime,
};
use subscriptions::notifications::{self, NotificationsAppletProxy};
use tokio::sync::mpsc::Sender;

const PANEL_RADIUS: f32 = 22.0;
const CARD_RADIUS: f32 = 16.0;
const TILE_RADIUS: f32 = 10.0;

#[derive(Clone, Copy)]
struct Ui {
    panel: Background,
    panel_base: Color,
    on: Color,
    on_soft: Color,
    on_muted: Color,
    on_dim: Color,
    on_faint: Color,
    accent: Color,
    accent_hover: Color,
    accent_pressed: Color,
    on_accent: Color,
    accent_soft: Color,
    accent_soft_hover: Color,
    accent_line: Color,
    card: Color,
    card_hover: Color,
    card_unread: Color,
    card_unread_hover: Color,
    border: Color,
    border_strong: Color,
    divider: Color,
    tile: Color,
    control: Color,
    control_hover: Color,
    control_pressed: Color,
    control_border: Color,
    track: Color,
    switch_off: Color,
    shadow: Shadow,
}

impl Ui {
    fn from_theme(theme: &cosmic::Theme) -> Self {
        let cosmic = theme.cosmic();
        let surface = cosmic.background(theme.transparent);
        let base = Color::from(surface.base);
        let on = Color::from(surface.on);
        let accent = Color::from(cosmic.accent.base);
        let dark = cosmic.is_dark;
        Self {
            panel: glass_surface(base, dark),
            panel_base: opaque(base),
            on,
            on_soft: alpha(on, 0.88),
            on_muted: alpha(on, 0.74),
            on_dim: alpha(on, 0.62),
            on_faint: alpha(on, 0.42),
            accent,
            accent_hover: Color::from(cosmic.accent.hover),
            accent_pressed: Color::from(cosmic.accent.pressed),
            on_accent: Color::from(cosmic.on_accent_color()),
            accent_soft: alpha(accent, 0.15),
            accent_soft_hover: alpha(accent, 0.22),
            accent_line: alpha(accent, 0.46),
            card: alpha(on, 0.045),
            card_hover: alpha(on, 0.085),
            card_unread: alpha(on, 0.075),
            card_unread_hover: alpha(on, 0.115),
            border: alpha(on, 0.075),
            border_strong: alpha(on, 0.16),
            divider: alpha(on, 0.075),
            tile: alpha(on, 0.08),
            control: alpha(on, 0.075),
            control_hover: alpha(on, 0.12),
            control_pressed: alpha(on, 0.17),
            control_border: alpha(on, 0.09),
            track: alpha(on, 0.12),
            switch_off: alpha(on, 0.18),
            shadow: Shadow {
                color: Color::from_rgba8(0, 0, 0, if dark { 0.42 } else { 0.22 }),
                offset: Vector::new(0.0, 12.0),
                blur_radius: 36.0,
            },
        }
    }
}

fn opaque(color: Color) -> Color {
    Color { a: 1.0, ..color }
}

fn alpha(color: Color, a: f32) -> Color {
    Color {
        a: a.clamp(0.0, 1.0),
        ..color
    }
}

fn mix(base: Color, tint: Color, amount: f32) -> Color {
    Color {
        r: base.r + (tint.r - base.r) * amount,
        g: base.g + (tint.g - base.g) * amount,
        b: base.b + (tint.b - base.b) * amount,
        a: base.a,
    }
}

fn glass_surface(base: Color, dark: bool) -> Background {
    let top = mix(base, Color::WHITE, if dark { 0.09 } else { 0.24 });
    let bottom = mix(base, Color::BLACK, if dark { 0.28 } else { 0.06 });
    Background::Gradient(Gradient::Linear(
        Linear::new(Radians(std::f32::consts::PI))
            .add_stop(0.0, top)
            .add_stop(0.44, base)
            .add_stop(1.0, bottom),
    ))
}

fn ui() -> Ui {
    Ui::from_theme(&theme::active())
}

pub fn run() -> cosmic::iced::Result {
    localize::localize();
    cosmic::applet::run::<Notifications>(())
}

struct Notifications {
    core: cosmic::app::Core,
    config: NotificationsConfig,
    config_helper: Option<Config>,
    popup: Option<window::Id>,
    notifications_tx: Option<Sender<notifications::Input>>,
    proxy: NotificationsAppletProxy<'static>,
    state: AppletState,
    settings_open: bool,
    reply_open: Option<u32>,
    reply_drafts: HashMap<u32, String>,
    hovered: Option<u32>,
    center_autosize_id: widget::Id,
}

impl Notifications {
    fn unread_count(&self) -> usize {
        self.state.notifications.iter().filter(|r| !r.read).count()
    }

    fn icon_name(&self) -> &'static str {
        if self.state.do_not_disturb {
            "cosmic-applet-notification-disabled-symbolic"
        } else if self.unread_count() > 0 {
            "cosmic-applet-notification-new-symbolic"
        } else {
            "cosmic-applet-notification-symbolic"
        }
    }

    fn send_input(&self, input: notifications::Input) {
        let Some(tx) = &self.notifications_tx else {
            return;
        };
        if let Err(err) = tx.try_send(input) {
            tracing::error!("Failed to send notification applet input: {err}");
        }
    }

    fn persist_config(&mut self) {
        if let Some(helper) = &self.config_helper
            && let Err(err) = self.config.write_entry(helper)
        {
            tracing::error!("Failed to save notification settings: {err}");
        }
    }

    fn set_state(&mut self, state: AppletState) {
        self.config.do_not_disturb = state.do_not_disturb;
        self.config.show_popups = state.show_popups;
        self.config.popup_timeout = state.popup_timeout;
        self.config.keep_history = state.keep_history;
        self.config.blocked_apps = state.blocked_apps.clone();
        self.state = state;
        if let Some(id) = self.reply_open
            && !self.state.notifications.iter().any(|record| record.id() == id)
        {
            self.reply_open = None;
        }
        let present: Vec<u32> = self
            .state
            .notifications
            .iter()
            .map(NotificationRecord::id)
            .collect();
        self.reply_drafts.retain(|id, _| present.contains(id));
        if let Some(hover) = self.hovered
            && !present.contains(&hover)
        {
            self.hovered = None;
        }
    }

    fn toggle_reply(&mut self, id: u32) {
        if self.reply_open == Some(id) {
            self.reply_open = None;
        } else {
            self.reply_open = Some(id);
        }
    }

    fn submit_reply(&mut self, id: u32, text: String) {
        let clean = text.trim().to_string();
        if clean.is_empty() {
            return;
        }
        self.send_input(notifications::Input::Reply(id, clean));
        if self.reply_open == Some(id) {
            self.reply_open = None;
        }
        self.reply_drafts.remove(&id);
    }

    fn dismiss(&mut self, id: u32) {
        if self.reply_open == Some(id) {
            self.reply_open = None;
        }
        self.reply_drafts.remove(&id);
        self.send_input(notifications::Input::Dismiss(id));
    }

    fn clear_all(&mut self) {
        self.reply_open = None;
        self.reply_drafts.clear();
        self.hovered = None;
        self.send_input(notifications::Input::ClearAll);
    }

    fn card_view<'a>(&'a self, record: &'a NotificationRecord) -> Element<'a, Message> {
        let ui = Ui::from_theme(&cosmic::theme::active());
        let notification = &record.notification;
        let id = notification.id;
        let unread = !record.read;
        let hovered = self.hovered == Some(id);

        let icon_el: Element<'a, Message> = if let Some(icon) = app_notification_icon(notification) {
            icon.size(19).into()
        } else {
            icon::from_name("cosmic-applet-notification-symbolic")
                .size(18)
                .symbolic(true)
                .into()
        };
        let icon_box_el = icon_box(icon_el, 36.0, ui.tile, ui.on_soft);

        let mut meta = row![].spacing(6).align_y(Alignment::Center);
        if unread {
            meta = meta.push(
                container(space::horizontal().width(7).height(7)).class(
                    theme::Container::custom(move |_| container::Style {
                        background: Some(Background::Color(ui.accent)),
                        border: Border {
                            radius: 4.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                ),
            );
        }
        meta = meta.push(label_font(
            &notification.app_name,
            11.5,
            if unread { ui.on_soft } else { ui.on_muted },
            cosmic::font::semibold(),
        ));
        meta = meta
            .push(label("·", 11.5, ui.on_faint))
            .push(label(relative_time(notification.time), 11.5, ui.on_muted));
        if unread && record.updated {
            meta = meta.push(
                container(label_font("UPDATED", 9.0, ui.on_accent, cosmic::font::semibold()))
                    .padding([2, 6])
                    .class(theme::Container::custom(move |_| container::Style {
                        background: Some(Background::Color(ui.accent)),
                        text_color: Some(ui.on_accent),
                        border: Border {
                            radius: 6.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    })),
            );
        }

        let mut body = column![
            meta,
            label_font(
                notification.summary.lines().next().unwrap_or_default(),
                14.5,
                if unread { ui.on } else { ui.on_soft },
                cosmic::font::semibold(),
            ),
        ]
        .spacing(3)
        .width(Length::Fill);
        if !notification.body.is_empty() {
            body = body.push(
                Element::from(
                    rich_text(markup::html_to_spans(&notification.body))
                        .size(13.0)
                        .line_height(1.38)
                        .class(theme::Text::Color(ui.on_muted))
                        .width(Length::Fill),
                )
                .map(|_: ()| Message::Ignore),
            );
        }
        if let Some(progress) = record.progress {
            body = body.push(
                row![
                    determinate_linear(f32::from(progress) / 100.0)
                        .width(Length::Fill)
                        .girth(5.0)
                        .bar_color(ui.accent)
                        .track_color(ui.track)
                        .border_radius(3.0),
                    label_font(
                        format!("{progress}%"),
                        11.5,
                        ui.accent,
                        cosmic::font::semibold()
                    ),
                ]
                .spacing(8)
                .align_y(Alignment::Center)
                .padding([7, 0, 0, 0]),
            );
        }
        if let Some(reply) = &record.reply_text {
            let arrow: Element<'a, Message> = container(
                icon::from_name("go-next-symbolic")
                    .size(13)
                    .symbolic(true),
            )
            .padding(0)
            .class(theme::Container::custom(move |_| container::Style {
                icon_color: Some(ui.accent),
                ..Default::default()
            }))
            .into();
            body = body.push(
                row![arrow, label(format!("You: {reply}"), 12.5, ui.on_soft)]
                    .spacing(6)
                    .align_y(Alignment::Start)
                    .padding([6, 0, 0, 0]),
            );
        }

        let dismiss = ghost_icon_button(
            "window-close-symbolic",
            28.0,
            15,
            Message::Dismiss(id),
        );
        let top = row![icon_box_el, body, dismiss]
            .spacing(10)
            .align_y(Alignment::Start)
            .width(Length::Fill);

        let mut card = column![top].spacing(0).width(Length::Fill);

        let mut actions = row![].spacing(7).align_y(Alignment::Center);
        let mut has_actions = false;
        for (action, action_label) in &notification.actions {
            if matches!(action, ActionId::Default) {
                continue;
            }
            let message = if matches!(action, ActionId::Custom(key) if key == "inline-reply") {
                Message::ToggleReply(id)
            } else {
                Message::ActionClicked(id, action.clone())
            };
            actions = actions.push(pill(action_label, false, Some(message)));
            has_actions = true;
        }
        if has_actions {
            card = card.push(container(actions).padding([10, 0, 0, 0]));
        }

        if self.reply_open == Some(id) && notification.has_inline_reply() {
            let placeholder = notification
                .reply_placeholder()
                .map(str::to_string)
                .unwrap_or_else(|| {
                    format!(
                        "Reply to {}…",
                        notification.summary.lines().next().unwrap_or_default()
                    )
                });
            let value = self
                .reply_drafts
                .get(&id)
                .map(String::as_str)
                .unwrap_or("");
            let input = text_input::text_input(placeholder, value)
                .on_input(move |text| Message::ReplyInput(id, text))
                .on_submit(move |text| Message::ReplySubmit(id, text))
                .padding([8, 11])
                .size(13.0)
                .width(Length::Fill)
                .style(theme::TextInput::Default);
            let draft = value.trim().to_string();
            let send_msg = if draft.is_empty() {
                None
            } else {
                Some(Message::ReplySubmit(id, draft))
            };
            let send = pill("Send", true, send_msg);
            card = card.push(
                row![input, send]
                    .spacing(6)
                    .align_y(Alignment::Center)
                    .padding([9, 0, 0, 0])
                    .width(Length::Fill),
            );
        }

        let bg = match (unread, hovered) {
            (true, true) => ui.card_unread_hover,
            (true, false) => ui.card_unread,
            (false, true) => ui.card_hover,
            (false, false) => ui.card,
        };
        let border_color = if unread || hovered {
            ui.border_strong
        } else {
            ui.border
        };
        let card = container(card)
            .width(Length::Fill)
            .padding([12, 12])
            .class(theme::Container::custom(move |_| container::Style {
                background: Some(Background::Color(bg)),
                text_color: Some(ui.on_soft),
                icon_color: Some(ui.on_soft),
                border: Border {
                    radius: CARD_RADIUS.into(),
                    width: 1.0,
                    color: border_color,
                },
                ..Default::default()
            }));

        mouse_area(card)
            .on_press(Message::MarkRead(id))
            .on_enter(Message::CardHover(id, true))
            .on_exit(Message::CardHover(id, false))
            .into()
    }

    fn view_center(&self) -> Element<'_, Message> {
        let ui = ui();
        let unread = self.unread_count();
        let mut summary = row![].spacing(5).align_y(Alignment::Center);
        if unread > 0 {
            summary = summary
                .push(label(format!("{unread} unread ·"), 12.0, ui.on_muted))
                .push(link_button("Mark all read", Message::MarkAllRead));
        } else {
            summary = summary.push(label("All caught up", 12.0, ui.on_muted));
        }
        let header_left = column![
            label_font("Notifications", 18.0, ui.on, cosmic::font::semibold()),
            summary,
        ]
        .spacing(3);
        let head_actions = row![
            ghost_icon_button(
                "emblem-system-symbolic",
                32.0,
                18,
                Message::OpenSettings,
            ),
            clear_all_button(!self.state.notifications.is_empty()),
        ]
        .spacing(2)
        .align_y(Alignment::Center);
        let header = container(
            row![
                header_left,
                space::horizontal().width(Length::Fill),
                head_actions,
            ]
            .align_y(Alignment::Start)
            .width(Length::Fill),
        )
        .padding([0, 0, 12, 0]);

        let dnd = self.state.do_not_disturb;
        let dnd_row = row![
            icon_box(
                icon::from_name("notification-disabled-symbolic")
                    .size(18)
                    .symbolic(true)
                    .into(),
                34.0,
                if dnd { ui.accent_soft } else { ui.tile },
                if dnd { ui.accent } else { ui.on_soft },
            ),
            column![
                label_font("Do not disturb", 14.0, ui.on, cosmic::font::semibold()),
                label(
                    if dnd {
                        "Popups and badge are silenced"
                    } else {
                        "Popups and badge are shown"
                    },
                    12.0,
                    ui.on_muted,
                ),
            ]
            .spacing(2)
            .width(Length::Fill),
            switch_visual(dnd),
        ]
        .spacing(11)
        .align_y(Alignment::Center)
        .width(Length::Fill);
        let dnd_active_bg = if dnd { ui.accent_soft } else { alpha(ui.on, 0.035) };
        let dnd_hover_bg = if dnd {
            ui.accent_soft_hover
        } else {
            alpha(ui.on, 0.07)
        };
        let dnd_pressed_bg = if dnd {
            alpha(ui.accent, 0.28)
        } else {
            alpha(ui.on, 0.11)
        };
        let dnd_border = if dnd { ui.accent_line } else { ui.border };
        let dnd_button = button::custom(dnd_row)
            .on_press(Message::DoNotDisturb(!dnd))
            .padding([10, 12])
            .width(Length::Fill)
            .class(theme::Button::Custom {
                active: Box::new(move |_focused, _theme| button::Style {
                    background: Some(Background::Color(dnd_active_bg)),
                    border_radius: 16.0.into(),
                    border_width: 1.0,
                    border_color: dnd_border,
                    text_color: Some(ui.on),
                    icon_color: Some(ui.on_soft),
                    ..Default::default()
                }),
                hovered: Box::new(move |_focused, _theme| button::Style {
                    background: Some(Background::Color(dnd_hover_bg)),
                    border_radius: 16.0.into(),
                    border_width: 1.0,
                    border_color: dnd_border,
                    text_color: Some(ui.on),
                    icon_color: Some(ui.on_soft),
                    ..Default::default()
                }),
                pressed: Box::new(move |_focused, _theme| button::Style {
                    background: Some(Background::Color(dnd_pressed_bg)),
                    border_radius: 16.0.into(),
                    border_width: 1.0,
                    border_color: dnd_border,
                    text_color: Some(ui.on),
                    icon_color: Some(ui.on_soft),
                    ..Default::default()
                }),
                disabled: Box::new(move |_theme| button::Style {
                    background: Some(Background::Color(dnd_active_bg)),
                    border_radius: 16.0.into(),
                    border_width: 1.0,
                    border_color: dnd_border,
                    text_color: Some(ui.on),
                    icon_color: Some(ui.on_soft),
                    ..Default::default()
                }),
            });
        let dnd_section = container(dnd_button).padding([0, 0, 12, 0]);

        let history: Element<'_, Message> = if self.state.notifications.is_empty() {
            empty_state()
        } else {
            let mut list = column![].spacing(8).width(Length::Fill);
            for record in &self.state.notifications {
                list = list.push(self.card_view(record));
            }
            container(scrollable(list).height(Length::Shrink))
                .max_height(560.0)
                .width(Length::Fill)
                .into()
        };

        let footer = container(label(
            if self.state.keep_history {
                "History is saved on this device."
            } else {
                "History is not saved between reloads."
            },
            11.5,
            ui.on_dim,
        ))
        .padding([12, 2, 0, 2]);

        column![header, dnd_section, history, footer]
            .width(Length::Fill)
            .spacing(0)
            .into()
    }

    fn view_settings(&self) -> Element<'_, Message> {
        let ui = ui();
        let header = container(
            row![
                ghost_icon_button(
                    "go-previous-symbolic",
                    32.0,
                    18,
                    Message::BackToCenter,
                ),
                label_font(
                    "Notification settings",
                    18.0,
                    ui.on,
                    cosmic::font::semibold()
                ),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        )
        .padding([0, 0, 10, 0]);

        let show_popups = setting_row(
            "Show popups",
            "Banners for new notifications",
            switch_button(self.state.show_popups, Message::ShowPopups(!self.state.show_popups)),
        );
        let timeout = self.state.popup_timeout;
        let timeout_block = container(
            column![
                label_font(
                    "Auto-dismiss popups",
                    14.0,
                    ui.on,
                    cosmic::font::semibold()
                ),
                label("How long banners stay visible", 12.0, ui.on_muted),
                container(
                    container(
                        row![
                            seg_button("4s", timeout == 4, Message::PopupTimeout(4)),
                            seg_button("8s", timeout == 8, Message::PopupTimeout(8)),
                            seg_button("Never", timeout == 0, Message::PopupTimeout(0)),
                        ]
                        .spacing(2)
                    )
                    .padding(3)
                    .width(Length::Shrink)
                    .class(theme::Container::custom(move |_| container::Style {
                        background: Some(Background::Color(alpha(ui.on, 0.05))),
                        border: Border {
                            radius: 14.0.into(),
                            width: 1.0,
                            color: ui.border,
                        },
                        ..Default::default()
                    })),
                )
                .padding([8, 0, 0, 0]),
            ]
            .spacing(2)
            .width(Length::Fill),
        )
        .padding([12, 0, 12, 0]);
        let keep_history = setting_row(
            "Keep history",
            "Persist notification history across reloads",
            switch_button(
                self.state.keep_history,
                Message::KeepHistory(!self.state.keep_history),
            ),
        );
        let apps_list: Element<'_, Message> = if self.state.apps.is_empty() {
            container(label(
                "Apps appear here after they send a notification.",
                12.0,
                ui.on_dim,
            ))
            .padding([8, 0, 0, 0])
            .into()
        } else {
            let mut list = column![].spacing(0).width(Length::Fill);
            for app in &self.state.apps {
                let blocked = self
                    .state
                    .blocked_apps
                    .iter()
                    .any(|key| key == &app.key);
                list = list.push(app_row(app, blocked));
            }
            container(scrollable(list).height(Length::Shrink))
                .max_height(230.0)
                .width(Length::Fill)
                .padding([4, 0, 0, 0])
                .into()
        };
        let apps_section = container(
            column![
                label_font(
                    "App notifications",
                    14.0,
                    ui.on,
                    cosmic::font::semibold()
                ),
                label(
                    "Choose which apps can send notifications",
                    12.0,
                    ui.on_muted
                ),
                apps_list,
            ]
            .spacing(2)
            .width(Length::Fill),
        )
        .padding([12, 0, 0, 0]);
        let note = container(label(
            "Changes save automatically. DND stays in the Notifications panel.",
            11.5,
            ui.on_dim,
        ))
        .padding([12, 0, 0, 0]);

        column![
            header,
            show_popups,
            divider_line(),
            timeout_block,
            divider_line(),
            keep_history,
            divider_line(),
            apps_section,
            note,
        ]
        .width(Length::Fill)
        .spacing(0)
        .into()
    }
}

#[derive(Debug, Clone)]
enum Message {
    TogglePopup,
    CloseRequested(window::Id),
    DoNotDisturb(bool),
    ShowPopups(bool),
    PopupTimeout(u32),
    KeepHistory(bool),
    ToggleAppBlocked(String),
    NotificationEvent(notifications::Output),
    Config(NotificationsConfig),
    ActionClicked(u32, ActionId),
    Dismiss(u32),
    ClearAll,
    MarkRead(u32),
    MarkAllRead,
    ToggleReply(u32),
    ReplyInput(u32, String),
    ReplySubmit(u32, String),
    OpenSettings,
    BackToCenter,
    CardHover(u32, bool),
    Ignore,
    Surface(surface::Action<Message>),
}

impl cosmic::Application for Notifications {
    type Message = Message;
    type Executor = cosmic::SingleThreadExecutor;
    type Flags = ();
    const APP_ID: &'static str = "com.system76.CosmicAppletNotifications";

    fn init(core: cosmic::app::Core, _flags: Self::Flags) -> (Self, app::Task<Self::Message>) {
        let helper = Config::new(
            cosmic_notifications_config::ID,
            NotificationsConfig::VERSION,
        )
        .ok();

        let config: NotificationsConfig = helper
            .as_ref()
            .map(|helper| {
                NotificationsConfig::get_entry(helper).unwrap_or_else(|(errors, config)| {
                    for err in errors {
                        tracing::error!("{:?}", err);
                    }
                    config
                })
            })
            .unwrap_or_default();
        let state = AppletState {
            do_not_disturb: config.do_not_disturb,
            show_popups: config.show_popups,
            popup_timeout: config.popup_timeout,
            keep_history: config.keep_history,
            blocked_apps: config.blocked_apps.clone(),
            apps: Vec::new(),
            notifications: Vec::new(),
        };
        let notifications_app = Self {
            core,
            config,
            config_helper: helper,
            popup: None,
            notifications_tx: None,
            proxy: block_on(crate::subscriptions::notifications::get_proxy())
                .expect("Failed to get proxy"),
            state,
            settings_open: false,
            reply_open: None,
            reply_drafts: HashMap::new(),
            hovered: None,
            center_autosize_id: widget::Id::new("cosmic-notifications-center"),
        };
        (notifications_app, Task::none())
    }

    fn core(&self) -> &cosmic::app::Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut cosmic::app::Core {
        &mut self.core
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        Some(cosmic::applet::style())
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            self.core
                .watch_config(cosmic_notifications_config::ID)
                .map(|res| {
                    for err in res.errors {
                        tracing::error!("{:?}", err);
                    }
                    Message::Config(res.config)
                }),
            subscriptions::notifications::notifications(self.proxy.clone())
                .map(Message::NotificationEvent),
        ])
    }

    fn update(&mut self, message: Self::Message) -> app::Task<Self::Message> {
        match message {
            Message::TogglePopup => {
                if let Some(p) = self.popup.take() {
                    self.settings_open = false;
                    self.hovered = None;
                    self.send_input(notifications::Input::SetCenterOpen(false));
                    return destroy_popup(p);
                }
                self.settings_open = false;
                self.send_input(notifications::Input::SetCenterOpen(true));
                return cosmic::surface::surface_task(cosmic::surface::action::app_popup(
                    |_| Default::default(),
                    |app: &mut Self| {
                        let new_id = window::Id::unique();
                        app.popup.replace(new_id);
                        let mut settings = app.core.applet.get_popup_settings(
                            app.core.main_window_id().unwrap(),
                            new_id,
                            None,
                            None,
                            None,
                        );
                        settings.positioner.size_limits = Limits::NONE
                            .min_width(360.0)
                            .max_width(372.0)
                            .min_height(1.0)
                            .max_height(900.0);
                        settings
                    },
                    None,
                ));
            }
            Message::CloseRequested(id) => {
                if Some(id) == self.popup {
                    self.popup = None;
                    self.settings_open = false;
                    self.hovered = None;
                    self.send_input(notifications::Input::SetCenterOpen(false));
                }
            }
            Message::DoNotDisturb(b) => {
                self.state.do_not_disturb = b;
                self.config.do_not_disturb = b;
                self.persist_config();
            }
            Message::ShowPopups(b) => {
                self.state.show_popups = b;
                self.config.show_popups = b;
                self.persist_config();
            }
            Message::PopupTimeout(seconds) => {
                self.state.popup_timeout = seconds;
                self.config.popup_timeout = seconds;
                self.persist_config();
            }
            Message::KeepHistory(b) => {
                self.state.keep_history = b;
                self.config.keep_history = b;
                self.persist_config();
            }
            Message::ToggleAppBlocked(key) => {
                if let Some(pos) = self.state.blocked_apps.iter().position(|k| k == &key) {
                    self.state.blocked_apps.remove(pos);
                    self.config.blocked_apps.retain(|k| k != &key);
                } else {
                    self.state.blocked_apps.push(key.clone());
                    if !self.config.blocked_apps.contains(&key) {
                        self.config.blocked_apps.push(key.clone());
                    }
                    self.state
                        .notifications
                        .retain(|record| record.notification.app_key() != key);
                }
                self.persist_config();
            }
            Message::NotificationEvent(event) => match event {
                notifications::Output::Ready(tx) => {
                    self.notifications_tx = Some(tx);
                    self.send_input(notifications::Input::RequestState);
                }
                notifications::Output::State(state) => {
                    self.set_state(state);
                }
            },
            Message::Config(config) => {
                self.config = config;
                self.state.do_not_disturb = self.config.do_not_disturb;
                self.state.show_popups = self.config.show_popups;
                self.state.popup_timeout = self.config.popup_timeout;
                self.state.keep_history = self.config.keep_history;
                self.state.blocked_apps = self.config.blocked_apps.clone();
            }
            Message::ActionClicked(id, action) => {
                if matches!(&action, ActionId::Custom(key) if key == "inline-reply") {
                    self.toggle_reply(id);
                } else {
                    self.send_input(notifications::Input::InvokeAction(
                        id,
                        action.to_string(),
                    ));
                }
            }
            Message::Dismiss(id) => {
                self.dismiss(id);
            }
            Message::ClearAll => {
                self.clear_all();
            }
            Message::MarkRead(id) => {
                self.send_input(notifications::Input::MarkRead(id));
            }
            Message::MarkAllRead => {
                self.send_input(notifications::Input::MarkAllRead);
            }
            Message::ToggleReply(id) => {
                self.toggle_reply(id);
            }
            Message::ReplyInput(id, text) => {
                let truncated: String = text.chars().take(160).collect();
                self.reply_drafts.insert(id, truncated);
            }
            Message::ReplySubmit(id, text) => {
                self.submit_reply(id, text);
            }
            Message::OpenSettings => {
                self.settings_open = true;
            }
            Message::BackToCenter => {
                self.settings_open = false;
            }
            Message::CardHover(id, inside) => {
                if inside {
                    self.hovered = Some(id);
                } else if self.hovered == Some(id) {
                    self.hovered = None;
                }
            }
            Message::Ignore => {}
            Message::Surface(a) => {
                return cosmic::task::message(cosmic::Action::Surface(a));
            }
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        let icon_name = self.icon_name();
        let icon_button = self
            .core
            .applet
            .icon_button(icon_name)
            .on_press(Message::TogglePopup);
        let unread = self.unread_count();
        let show_badge = unread > 0 && !self.state.do_not_disturb && self.popup.is_none();
        if show_badge {
            let ui = ui();
            let badge_text = if unread > 9 {
                "9+".to_string()
            } else {
                unread.to_string()
            };
            let badge_width = if unread > 9 { 22.0 } else { 16.0 };
            let badge = container(
                text::text(badge_text)
                    .size(9.5)
                    .font(cosmic::font::semibold())
                    .class(theme::Text::Color(ui.on_accent)),
            )
            .width(Length::Fixed(badge_width))
            .height(Length::Fixed(16.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .class(theme::Container::custom(move |_| container::Style {
                background: Some(Background::Color(ui.accent)),
                text_color: Some(ui.on_accent),
                border: Border {
                    radius: 8.0.into(),
                    width: 1.0,
                    color: ui.panel_base,
                },
                ..Default::default()
            }));
            let overlay = container(badge)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::End)
                .align_y(Alignment::Start)
                .padding([1, 1]);
            let layered = cosmic::iced::widget::stack(vec![
                Element::from(icon_button),
                Element::from(overlay),
            ]);
            self.core.applet.autosize_window(layered).into()
        } else {
            self.core.applet.autosize_window(icon_button).into()
        }
    }

    fn view_window(&self, _id: window::Id) -> Element<'_, Message> {
        let content = if self.settings_open {
            self.view_settings()
        } else {
            self.view_center()
        };
        let panel = container(content)
            .width(Length::Fill)
            .padding(16)
            .class(theme::Container::custom(|theme| {
                let ui = Ui::from_theme(theme);
                container::Style {
                    background: Some(ui.panel),
                    text_color: Some(ui.on),
                    icon_color: Some(ui.on),
                    border: Border {
                        radius: PANEL_RADIUS.into(),
                        width: 1.0,
                        color: ui.border_strong,
                    },
                    shadow: ui.shadow,
                    ..Default::default()
                }
            }));
        widget::autosize::autosize(panel, self.center_autosize_id.clone())
            .min_width(360.0)
            .max_width(372.0)
            .min_height(1.0)
            .max_height(860.0)
            .into()
    }

    fn on_close_requested(&self, id: window::Id) -> Option<Message> {
        Some(Message::CloseRequested(id))
    }
}

fn label<'a>(value: impl Into<Cow<'a, str>> + 'a, size: f32, color: Color) -> Element<'a, Message> {
    text::text(value)
        .size(size)
        .class(theme::Text::Color(color))
        .into()
}

fn label_font<'a>(
    value: impl Into<Cow<'a, str>> + 'a,
    size: f32,
    color: Color,
    font: cosmic::font::Font,
) -> Element<'a, Message> {
    text::text(value)
        .size(size)
        .font(font)
        .class(theme::Text::Color(color))
        .into()
}

fn relative_time(time: SystemTime) -> String {
    let Ok(duration) = SystemTime::now().duration_since(time) else {
        return "Just now".to_string();
    };
    let seconds = duration.as_secs();
    if seconds < 45 {
        "Just now".to_string()
    } else {
        let minutes = (seconds + 30) / 60;
        if minutes < 60 {
            format!("{minutes} min ago")
        } else {
            let hours = minutes / 60;
            if hours < 24 {
                format!("{hours} hr ago")
            } else {
                let days = hours / 24;
                format!("{days} d ago")
            }
        }
    }
}

fn app_info_icon<'a>(app: &'a AppInfo) -> Element<'a, Message> {
    if !app.icon.is_empty() {
        if app.icon.starts_with("file://")
            && let Ok(url) = url::Url::parse(&app.icon)
            && let Ok(path) = url.to_file_path()
        {
            return icon::icon(icon::from_path(path)).size(17).into();
        }
        return icon::from_name(app.icon.as_str()).size(17).into();
    }
    icon::from_name("cosmic-applet-notification-symbolic")
        .size(17)
        .symbolic(true)
        .into()
}

fn app_row<'a>(app: &'a AppInfo, blocked: bool) -> Element<'a, Message> {
    let ui = ui();
    let allowed = !blocked;
    let name_color = if blocked { ui.on_muted } else { ui.on };
    container(
        row![
            icon_box(app_info_icon(app), 28.0, ui.tile, ui.on_soft),
            label_font(
                app.name.as_str(),
                13.0,
                name_color,
                cosmic::font::semibold()
            ),
            space::horizontal().width(Length::Fill),
            switch_button(allowed, Message::ToggleAppBlocked(app.key.clone())),
        ]
        .spacing(10)
        .align_y(Alignment::Center)
        .width(Length::Fill),
    )
    .padding([5, 0, 5, 0])
    .into()
}

fn app_notification_icon(notification: &Notification) -> Option<icon::Icon> {
    match notification.image() {
        Some(Image::File(path)) => Some(icon::icon(icon::from_path(path.clone()))),
        Some(Image::Name(name)) => Some(icon::from_name(name.as_str()).into()),
        Some(Image::Data {
            width,
            height,
            data,
        }) => Some(icon::icon(icon::from_raster_pixels(
            *width,
            *height,
            data.clone(),
        ))),
        None => {
            if !notification.app_icon.is_empty() {
                if notification.app_icon.starts_with("file://")
                    && let Ok(url) = url::Url::parse(&notification.app_icon)
                    && let Ok(path) = url.to_file_path()
                {
                    return Some(icon::icon(icon::from_path(path)));
                }
                Some(icon::from_name(notification.app_icon.as_str()).into())
            } else {
                None
            }
        }
    }
}

fn icon_box<'a>(
    content: Element<'a, Message>,
    size: f32,
    bg: Color,
    fg: Color,
) -> Element<'a, Message> {
    container(content)
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .center_x(Length::Fixed(size))
        .center_y(Length::Fixed(size))
        .class(theme::Container::custom(move |_| container::Style {
            background: Some(Background::Color(bg)),
            text_color: Some(fg),
            icon_color: Some(fg),
            border: Border {
                radius: TILE_RADIUS.into(),
                ..Default::default()
            },
            ..Default::default()
        }))
        .into()
}

fn pill<'a>(
    value: impl Into<Cow<'a, str>> + 'a,
    primary: bool,
    message: Option<Message>,
) -> Element<'a, Message> {
    let ui = ui();
    let enabled = message.is_some();
    let text_color = if primary {
        if enabled {
            ui.on_accent
        } else {
            alpha(ui.on_accent, 0.55)
        }
    } else if enabled {
        ui.on_soft
    } else {
        ui.on_faint
    };
    let active_bg = if primary {
        if enabled {
            ui.accent
        } else {
            alpha(ui.accent, 0.32)
        }
    } else if enabled {
        ui.control
    } else {
        alpha(ui.on, 0.025)
    };
    let hover_bg = if primary {
        ui.accent_hover
    } else {
        ui.control_hover
    };
    let pressed_bg = if primary {
        ui.accent_pressed
    } else {
        ui.control_pressed
    };
    let border_width = if primary { 0.0 } else { 1.0 };
    let border_color = if primary { Color::TRANSPARENT } else { ui.control_border };
    button::custom(label_font(
        value,
        12.5,
        text_color,
        cosmic::font::semibold(),
    ))
    .on_press_maybe(message)
    .padding([6, 13])
    .class(theme::Button::Custom {
        active: Box::new(move |_focused, _theme| button::Style {
            background: Some(Background::Color(active_bg)),
            border_radius: 14.0.into(),
            border_width,
            border_color,
            text_color: Some(text_color),
            ..Default::default()
        }),
        hovered: Box::new(move |_focused, _theme| button::Style {
            background: Some(Background::Color(hover_bg)),
            border_radius: 14.0.into(),
            border_width,
            border_color,
            text_color: Some(if primary { ui.on_accent } else { ui.on }),
            ..Default::default()
        }),
        pressed: Box::new(move |_focused, _theme| button::Style {
            background: Some(Background::Color(pressed_bg)),
            border_radius: 14.0.into(),
            border_width,
            border_color,
            text_color: Some(if primary { ui.on_accent } else { ui.on }),
            ..Default::default()
        }),
        disabled: Box::new(move |_theme| button::Style {
            background: Some(Background::Color(active_bg)),
            border_radius: 14.0.into(),
            border_width,
            border_color,
            text_color: Some(text_color),
            ..Default::default()
        }),
    })
    .into()
}

fn link_button<'a>(value: &'a str, message: Message) -> Element<'a, Message> {
    let ui = ui();
    let hover = mix(ui.accent, Color::WHITE, 0.2);
    button::custom(label_font(
        value,
        12.0,
        ui.accent,
        cosmic::font::semibold(),
    ))
    .on_press(message)
    .padding([2, 3])
    .class(theme::Button::Custom {
        active: Box::new(move |_focused, _theme| button::Style {
            background: None,
            border_radius: 6.0.into(),
            text_color: Some(ui.accent),
            ..Default::default()
        }),
        hovered: Box::new(move |_focused, _theme| button::Style {
            background: Some(Background::Color(ui.accent_soft)),
            border_radius: 6.0.into(),
            text_color: Some(hover),
            ..Default::default()
        }),
        pressed: Box::new(move |_focused, _theme| button::Style {
            background: Some(Background::Color(ui.accent_soft_hover)),
            border_radius: 6.0.into(),
            text_color: Some(hover),
            ..Default::default()
        }),
        disabled: Box::new(move |_theme| button::Style {
            background: None,
            border_radius: 6.0.into(),
            text_color: Some(alpha(ui.accent, 0.4)),
            ..Default::default()
        }),
    })
    .into()
}

fn clear_all_button<'a>(enabled: bool) -> Element<'a, Message> {
    let ui = ui();
    let color = if enabled { ui.on_soft } else { ui.on_faint };
    button::custom(label("Clear all", 13.0, color))
        .on_press_maybe(enabled.then_some(Message::ClearAll))
        .padding([0, 10])
        .height(Length::Fixed(30.0))
        .class(theme::Button::Custom {
            active: Box::new(move |_focused, _theme| button::Style {
                background: None,
                border_radius: 15.0.into(),
                text_color: Some(color),
                ..Default::default()
            }),
            hovered: Box::new(move |_focused, _theme| button::Style {
                background: Some(Background::Color(ui.control_hover)),
                border_radius: 15.0.into(),
                text_color: Some(ui.on),
                ..Default::default()
            }),
            pressed: Box::new(move |_focused, _theme| button::Style {
                background: Some(Background::Color(ui.control_pressed)),
                border_radius: 15.0.into(),
                text_color: Some(ui.on),
                ..Default::default()
            }),
            disabled: Box::new(move |_theme| button::Style {
                background: None,
                border_radius: 15.0.into(),
                text_color: Some(ui.on_faint),
                ..Default::default()
            }),
        })
        .into()
}

fn ghost_icon_button<'a>(
    icon_name: &'a str,
    size: f32,
    icon_size: u16,
    message: Message,
) -> Element<'a, Message> {
    let ui = ui();
    let radius = size / 2.0;
    button::custom(
        icon::from_name(icon_name)
            .size(icon_size)
            .symbolic(true),
    )
    .on_press(message)
    .width(Length::Fixed(size))
    .height(Length::Fixed(size))
    .padding(0)
    .class(theme::Button::Custom {
        active: Box::new(move |_focused, _theme| button::Style {
            background: None,
            border_radius: radius.into(),
            icon_color: Some(ui.on_muted),
            text_color: Some(ui.on_soft),
            ..Default::default()
        }),
        hovered: Box::new(move |_focused, _theme| button::Style {
            background: Some(Background::Color(ui.control_hover)),
            border_radius: radius.into(),
            icon_color: Some(ui.on),
            text_color: Some(ui.on),
            ..Default::default()
        }),
        pressed: Box::new(move |_focused, _theme| button::Style {
            background: Some(Background::Color(ui.control_pressed)),
            border_radius: radius.into(),
            icon_color: Some(ui.on),
            text_color: Some(ui.on),
            ..Default::default()
        }),
        disabled: Box::new(move |_theme| button::Style {
            background: None,
            border_radius: radius.into(),
            icon_color: Some(ui.on_faint),
            text_color: Some(ui.on_faint),
            ..Default::default()
        }),
    })
    .into()
}

fn switch_visual<'a>(on: bool) -> Element<'a, Message> {
    let ui = ui();
    let knob_color = if on { ui.on_accent } else { ui.on_soft };
    let knob = container(space::horizontal().width(16).height(16)).class(
        theme::Container::custom(move |_| container::Style {
            background: Some(Background::Color(knob_color)),
            border: Border {
                radius: 8.0.into(),
                ..Default::default()
            },
            ..Default::default()
        }),
    );
    let track = row![
        space::horizontal().width(if on { 19 } else { 3 }),
        knob,
        space::horizontal().width(if on { 3 } else { 19 }),
    ]
    .align_y(Alignment::Center);
    container(track)
        .width(Length::Fixed(38.0))
        .height(Length::Fixed(22.0))
        .padding(0)
        .class(theme::Container::custom(move |_| container::Style {
            background: Some(Background::Color(if on { ui.accent } else { ui.switch_off })),
            border: Border {
                radius: 11.0.into(),
                width: 1.0,
                color: if on {
                    Color::TRANSPARENT
                } else {
                    ui.control_border
                },
            },
            ..Default::default()
        }))
        .into()
}

fn switch_button<'a>(on: bool, message: Message) -> Element<'a, Message> {
    button::custom(switch_visual(on))
        .on_press(message)
        .padding(0)
        .width(Length::Fixed(38.0))
        .height(Length::Fixed(22.0))
        .class(theme::Button::Custom {
            active: Box::new(|_focused, _theme| button::Style {
                background: None,
                border_radius: 11.0.into(),
                ..Default::default()
            }),
            hovered: Box::new(|_focused, _theme| button::Style {
                background: None,
                border_radius: 11.0.into(),
                ..Default::default()
            }),
            pressed: Box::new(|_focused, _theme| button::Style {
                background: None,
                border_radius: 11.0.into(),
                ..Default::default()
            }),
            disabled: Box::new(|_theme| button::Style {
                background: None,
                border_radius: 11.0.into(),
                ..Default::default()
            }),
        })
        .into()
}

fn seg_button<'a>(value: &'a str, selected: bool, message: Message) -> Element<'a, Message> {
    let ui = ui();
    let text_color = if selected { ui.on } else { ui.on_muted };
    let active_bg = if selected {
        ui.control_pressed
    } else {
        Color::TRANSPARENT
    };
    let hover_bg = if selected {
        ui.control_pressed
    } else {
        ui.control
    };
    button::custom(label_font(
        value,
        12.5,
        text_color,
        if selected {
            cosmic::font::semibold()
        } else {
            cosmic::font::default()
        },
    ))
    .on_press(message)
    .padding([5, 12])
    .class(theme::Button::Custom {
        active: Box::new(move |_focused, _theme| button::Style {
            background: Some(Background::Color(active_bg)),
            border_radius: 11.0.into(),
            text_color: Some(text_color),
            ..Default::default()
        }),
        hovered: Box::new(move |_focused, _theme| button::Style {
            background: Some(Background::Color(hover_bg)),
            border_radius: 11.0.into(),
            text_color: Some(ui.on),
            ..Default::default()
        }),
        pressed: Box::new(move |_focused, _theme| button::Style {
            background: Some(Background::Color(ui.control_pressed)),
            border_radius: 11.0.into(),
            text_color: Some(ui.on),
            ..Default::default()
        }),
        disabled: Box::new(move |_theme| button::Style {
            background: Some(Background::Color(active_bg)),
            border_radius: 11.0.into(),
            text_color: Some(alpha(text_color, 0.5)),
            ..Default::default()
        }),
    })
    .into()
}

fn divider_line<'a>() -> Element<'a, Message> {
    let ui = ui();
    container(space::horizontal().width(Length::Fill).height(1))
        .width(Length::Fill)
        .height(Length::Fixed(1.0))
        .padding(0)
        .class(theme::Container::custom(move |_| container::Style {
            background: Some(Background::Color(ui.divider)),
            ..Default::default()
        }))
        .into()
}

fn setting_row<'a>(
    title: &'a str,
    desc: &'a str,
    control: Element<'a, Message>,
) -> Element<'a, Message> {
    let ui = ui();
    container(
        row![
            column![
                label_font(title, 14.0, ui.on, cosmic::font::semibold()),
                label(desc, 12.0, ui.on_muted),
            ]
            .spacing(2)
            .width(Length::Fill),
            control,
        ]
        .spacing(10)
        .align_y(Alignment::Center)
        .width(Length::Fill),
    )
    .padding([11, 0, 11, 0])
    .into()
}

fn empty_state<'a>() -> Element<'a, Message> {
    let ui = ui();
    let tile = container(
        icon::from_name("emblem-ok-symbolic")
            .size(24)
            .symbolic(true),
    )
    .width(Length::Fixed(52.0))
    .height(Length::Fixed(52.0))
    .center_x(Length::Fixed(52.0))
    .center_y(Length::Fixed(52.0))
    .class(theme::Container::custom(move |_| container::Style {
        background: Some(Background::Color(ui.accent_soft)),
        icon_color: Some(ui.accent),
        border: Border {
            radius: 16.0.into(),
            width: 1.0,
            color: ui.accent_line,
        },
        ..Default::default()
    }));
    let icon_el: Element<'a, Message> = container(tile).padding([0, 0, 8, 0]).into();
    container(
        column![
            icon_el,
            label_font("No notifications", 15.0, ui.on, cosmic::font::semibold()),
            label("You're all caught up.", 12.5, ui.on_muted),
        ]
        .spacing(4)
        .align_x(Alignment::Center)
        .width(Length::Fill),
    )
    .width(Length::Fill)
    .padding([32, 12, 30, 12])
    .into()
}

#[allow(dead_code)]
fn _unused_spacing(_: Spacing) {}
#[allow(dead_code)]
fn _unused_token(_: TokenUpdate) {}
#[allow(dead_code)]
fn _unused_ellipsize(_: Ellipsize) {}
