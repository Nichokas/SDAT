use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::gio;
use ksni::{MenuItem, OfflineReason, Status, TrayMethods, menu::StandardItem};

use crate::{i18n::tr, settings::APP_ID};

enum Command {
    Open(Option<String>),
    Quit,
    WatcherAvailable(bool),
}

struct Tray {
    commands: async_channel::Sender<Command>,
    active: bool,
}

impl Tray {
    fn open(&self) {
        let token = ksni::current_xdg_activation_token().or_else(|| {
            // The tray host can deliver the token after the click. Keep the event
            // active while another worker handles the incoming D-Bus message.
            tokio::task::block_in_place(|| {
                std::thread::sleep(Duration::from_millis(5));
                ksni::current_xdg_activation_token()
            })
        });
        let _ = self.commands.try_send(Command::Open(token));
    }
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        APP_ID.into()
    }

    fn title(&self) -> String {
        "SDAT".into()
    }

    fn icon_name(&self) -> String {
        APP_ID.into()
    }

    fn status(&self) -> Status {
        if self.active {
            Status::Active
        } else {
            Status::Passive
        }
    }

    fn activate(&mut self, _: i32, _: i32) {
        self.open();
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            StandardItem {
                label: tr("Open SDAT"),
                activate: Box::new(|tray: &mut Self| tray.open()),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: tr("Quit"),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.commands.try_send(Command::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }

    fn watcher_online(&self) {
        let _ = self.commands.try_send(Command::WatcherAvailable(true));
    }

    fn watcher_offline(&self, _: OfflineReason) -> bool {
        let _ = self.commands.try_send(Command::WatcherAvailable(false));
        true
    }
}

pub fn install(window: &adw::ApplicationWindow) -> Rc<Cell<bool>> {
    let available = Rc::new(Cell::new(false));
    let ready = Rc::clone(&available);
    let weak_window = window.downgrade();
    glib::spawn_future_local(async move {
        let (commands, receiver) = async_channel::unbounded();
        let tray = Tray {
            commands,
            active: false,
        };
        let handle = match gio::spawn_blocking(move || {
            zbus::block_on(
                tray.disable_dbus_name(Path::new("/.flatpak-info").exists())
                    .assume_sni_available(true)
                    .spawn(),
            )
        })
        .await
        {
            Ok(Ok(handle)) => handle,
            Ok(Err(e)) => {
                log::debug!("system tray is unavailable: {e}");
                return;
            }
            Err(_) => {
                log::error!("system tray worker panicked");
                return;
            }
        };
        let Some(window) = weak_window.upgrade() else {
            handle.shutdown().await;
            return;
        };
        let visibility_handle = handle.clone();
        window.connect_visible_notify(move |w| {
            let w = w.downgrade();
            let handle = visibility_handle.clone();
            glib::spawn_future_local(async move {
                handle
                    .update(|tray| tray.active = w.upgrade().is_some_and(|w| !w.is_visible()))
                    .await;
            });
        });
        window.connect_destroy(move |_| drop(handle.shutdown()));
        ready.set(true);
        drop(window);

        while let Ok(command) = receiver.recv().await {
            let Some(window) = weak_window.upgrade() else {
                break;
            };
            match command {
                Command::Open(token) => {
                    if let Some(token) = token {
                        window.set_startup_id(&token);
                    }
                    window.present();
                }
                Command::Quit => {
                    if let Some(app) = window.application() {
                        app.quit();
                    }
                }
                Command::WatcherAvailable(available) => {
                    ready.set(available);
                    if !available && !window.is_visible() {
                        window.set_visible(true);
                        window.minimize();
                    }
                }
            }
        }
    });
    available
}
