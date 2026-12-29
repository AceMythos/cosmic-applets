// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

use cosmic::{
    iced::Subscription,
    iced::{
        futures::{self, FutureExt},
        stream,
    },
};
use cosmic_notifications_util::AppletState;
use futures_util::{SinkExt, StreamExt};
use std::{
    hash::Hash,
    os::unix::io::{FromRawFd, RawFd},
    pin::pin,
};
use tokio::sync::mpsc;
use tracing::{error, trace};
use zbus::{connection::Builder, proxy};

#[derive(Debug, Clone)]
pub enum Input {
    InvokeAction(u32, String),
    Reply(u32, String),
    MarkRead(u32),
    MarkAllRead,
    Dismiss(u32),
    ClearAll,
    SetCenterOpen(bool),
    RequestState,
}

#[derive(Debug, Clone)]
pub enum Output {
    Ready(mpsc::Sender<Input>),
    State(AppletState),
}

pub fn notifications(proxy: NotificationsAppletProxy<'static>) -> Subscription<Output> {
    struct Wrapper(NotificationsAppletProxy<'static>);

    impl Hash for Wrapper {
        fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
            std::any::TypeId::of::<NotificationsAppletProxy<'static>>().hash(state);
        }
    }
    Subscription::run_with(Wrapper(proxy), |Wrapper(proxy)| {
        let proxy = proxy.clone();
        stream::channel(
            50,
            move |mut output: futures::channel::mpsc::Sender<Output>| async move {
                let (sender, mut receiver) = mpsc::channel(10);
                _ = output.send(Output::Ready(sender)).await;

                let mut signal;
                let mut fail_count: u8 = 0;
                loop {
                    match proxy.receive_state_changed().await {
                        Ok(s) => {
                            signal = s;
                            break;
                        }
                        Err(err) => {
                            error!("Failed to subscribe to notification state changes: {err}");
                            fail_count = fail_count.saturating_add(1);
                            if fail_count > 5 {
                                error!("Failed to receive notification events");
                                // The applet needs the notifications daemon in order to work properly.
                                std::process::exit(0);
                            } else {
                                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                            }
                        }
                    }
                }

                trace!("Waiting for notification state...");
                if let Err(err) = proxy.get_state().await {
                    error!("Failed to request initial notification state: {err}");
                }

                loop {
                    let mut next_signal = signal.next();
                    let mut next_input = pin!(receiver.recv().fuse());
                    cosmic::iced::futures::select! {
                        v = next_signal => {
                            let Some(msg) = v else {
                                error!("Signal stream closed, ending notifications subscription");
                                break;
                            };
                            let Ok(args) = msg.args() else {
                                continue;
                            };
                            let json: &str = &args.state;
                            if let Some(state) = AppletState::from_json(json) {
                                _ = output.send(Output::State(state)).await;
                            } else {
                                error!("Failed to parse notification state from daemon");
                            }
                        }
                        v = next_input => {
                            match v {
                                Some(Input::InvokeAction(id, action)) => {
                                    if let Err(err) = proxy.invoke_action(id, action.clone()).await {
                                        error!("Failed to invoke action {id} {action}: {err}");
                                    }
                                }
                                Some(Input::Reply(id, text)) => {
                                    if let Err(err) = proxy.reply(id, &text).await {
                                        error!("Failed to reply to notification {id}: {err}");
                                    }
                                }
                                Some(Input::MarkRead(id)) => {
                                    if let Err(err) = proxy.mark_read(id).await {
                                        error!("Failed to mark notification {id} read: {err}");
                                    }
                                }
                                Some(Input::MarkAllRead) => {
                                    if let Err(err) = proxy.mark_all_read().await {
                                        error!("Failed to mark all notifications read: {err}");
                                    }
                                }
                                Some(Input::Dismiss(id)) => {
                                    if let Err(err) = proxy.dismiss(id).await {
                                        error!("Failed to dismiss notification {id}: {err}");
                                    }
                                }
                                Some(Input::ClearAll) => {
                                    if let Err(err) = proxy.clear_all().await {
                                        error!("Failed to clear notifications: {err}");
                                    }
                                }
                                Some(Input::SetCenterOpen(open)) => {
                                    if let Err(err) = proxy.set_center_open(open).await {
                                        error!("Failed to set notification center open state: {err}");
                                    }
                                }
                                Some(Input::RequestState) => {
                                    if let Err(err) = proxy.get_state().await {
                                        error!("Failed to request notification state: {err}");
                                    }
                                }
                                None => {
                                    error!("Channel closed, ending notifications subscription");
                                    break;
                                }
                            }
                        }
                    }
                }
            },
        )
    })
}

#[proxy(
    default_service = "com.system76.NotificationsApplet",
    interface = "com.system76.NotificationsApplet",
    default_path = "/com/system76/NotificationsApplet"
)]
pub trait NotificationsApplet {
    #[zbus(signal)]
    fn state_changed(&self, state: &str) -> zbus::Result<()>;

    fn invoke_action(&self, id: u32, action: String) -> zbus::Result<()>;

    fn reply(&self, id: u32, text: &str) -> zbus::Result<()>;

    fn mark_read(&self, id: u32) -> zbus::Result<()>;

    fn mark_all_read(&self) -> zbus::Result<()>;

    fn dismiss(&self, id: u32) -> zbus::Result<()>;

    fn clear_all(&self) -> zbus::Result<()>;

    fn set_center_open(&self, open: bool) -> zbus::Result<()>;

    fn get_state(&self) -> zbus::Result<()>;
}

pub async fn get_proxy() -> anyhow::Result<NotificationsAppletProxy<'static>> {
    let raw_fd = std::env::var("COSMIC_NOTIFICATIONS")?;
    let raw_fd = raw_fd.parse::<RawFd>()?;
    tracing::info!("Connecting to notifications daemon on fd {}", raw_fd);

    let stream = unsafe { std::os::unix::net::UnixStream::from_raw_fd(raw_fd) };
    stream.set_nonblocking(true)?;
    let conn = Builder::unix_stream(stream).p2p().build().await?;
    trace!("Applet connection created");
    let proxy = NotificationsAppletProxy::new(&conn).await?;

    Ok(proxy)
}
