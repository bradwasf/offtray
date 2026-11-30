//! The macOS menu bar. Command items come from the tested catalog in
//! `offtray_desktop_core::menu`; their events reach the page as
//! `shell-command` events.

use offtray_desktop_core::identity;
use offtray_desktop_core::menu::{self as catalog, Menu as Section};
use offtray_ipc::ShellCommand;
use tauri::menu::{
    AboutMetadataBuilder, Menu, MenuBuilder, MenuItemBuilder, PredefinedMenuItem, Submenu,
    SubmenuBuilder,
};
use tauri::{AppHandle, Wry};

use crate::state::Shared;
use crate::{home, lifecycle, main_window};

fn command_items(
    app: &AppHandle,
    section: Section,
) -> tauri::Result<Vec<tauri::menu::MenuItem<Wry>>> {
    catalog::items()
        .into_iter()
        .filter(|i| i.menu == section)
        .map(|i| {
            let mut b = MenuItemBuilder::with_id(i.id, i.title);
            if let Some(s) = &i.shortcut {
                b = b.accelerator(s.accelerator());
            }
            b.build(app)
        })
        .collect()
}

fn native_accelerator(id: &str) -> Option<String> {
    catalog::native_shortcuts()
        .into_iter()
        .find(|(n, _)| *n == id)
        .map(|(_, s)| s.accelerator())
}

fn add_items<'a>(
    mut b: SubmenuBuilder<'a, Wry, AppHandle>,
    items: &[tauri::menu::MenuItem<Wry>],
) -> SubmenuBuilder<'a, Wry, AppHandle> {
    for i in items {
        b = b.item(i);
    }
    b
}

#[allow(clippy::too_many_lines)] // one declarative menu tree
pub fn build(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let dev = crate::is_development_build();
    let about = AboutMetadataBuilder::new()
        .name(Some(identity::DISPLAY_NAME))
        .version(Some(if dev {
            format!("{} (local development build)", identity::VERSION)
        } else {
            identity::VERSION.to_owned()
        }))
        .copyright(Some(format!(
            "© {}. Apache License 2.0.",
            identity::COPYRIGHT_HOLDER
        )))
        .credits(Some(if dev {
            "LOCAL DEVELOPMENT BUILD. Signed ad hoc on this Mac; not notarized. Do not distribute."
                .to_owned()
        } else {
            "A private email client that runs on hardware you control.".to_owned()
        }))
        .build();

    let settings = command_items(app, Section::App)?;
    let host_settings = MenuItemBuilder::with_id("host_settings", "Host Settings…")
        .accelerator(native_accelerator("host_settings").unwrap_or_default())
        .build(app)?;
    let servers = MenuItemBuilder::with_id("servers", "Servers…")
        .accelerator(native_accelerator("servers").unwrap_or_default())
        .build(app)?;
    let quit = MenuItemBuilder::with_id("quit", format!("Quit {}", identity::DISPLAY_NAME))
        .accelerator("Super+Q")
        .build(app)?;
    let app_menu = add_items(
        SubmenuBuilder::new(app, identity::DISPLAY_NAME)
            .item(&PredefinedMenuItem::about(
                app,
                Some(&format!("About {}", identity::DISPLAY_NAME)),
                Some(about),
            )?)
            .separator(),
        &settings,
    )
    .item(&host_settings)
    .item(&servers)
    .separator()
    .item(&PredefinedMenuItem::services(app, None)?)
    .separator()
    .item(&PredefinedMenuItem::hide(app, None)?)
    .item(&PredefinedMenuItem::hide_others(app, None)?)
    .item(&PredefinedMenuItem::show_all(app, None)?)
    .separator()
    .item(&quit)
    .build()?;

    let file = add_items(
        SubmenuBuilder::new(app, "File"),
        &command_items(app, Section::File)?,
    )
    .separator()
    .item(&PredefinedMenuItem::close_window(app, None)?)
    .build()?;

    let edit = add_items(
        SubmenuBuilder::new(app, "Edit")
            .item(&PredefinedMenuItem::undo(app, None)?)
            .item(&PredefinedMenuItem::redo(app, None)?)
            .separator()
            .item(&PredefinedMenuItem::cut(app, None)?)
            .item(&PredefinedMenuItem::copy(app, None)?)
            .item(&PredefinedMenuItem::paste(app, None)?)
            .item(&PredefinedMenuItem::select_all(app, None)?)
            .separator(),
        &command_items(app, Section::Edit)?,
    )
    .build()?;

    let reload = MenuItemBuilder::with_id("reload", "Reload Page")
        .accelerator(native_accelerator("reload").unwrap_or_default())
        .build(app)?;
    let view = add_items(
        SubmenuBuilder::new(app, "View"),
        &command_items(app, Section::View)?,
    )
    .separator()
    .item(&reload)
    .separator()
    .item(&PredefinedMenuItem::fullscreen(app, None)?)
    .build()?;

    let mailbox = add_items(
        SubmenuBuilder::new(app, "Mailbox"),
        &command_items(app, Section::Mailbox)?,
    )
    .build()?;
    let message = add_items(
        SubmenuBuilder::new(app, "Message"),
        &command_items(app, Section::Message)?,
    )
    .build()?;

    let window = SubmenuBuilder::new(app, "Window")
        .item(&PredefinedMenuItem::minimize(app, None)?)
        .item(&PredefinedMenuItem::maximize(app, Some("Zoom"))?)
        .separator()
        .item(&PredefinedMenuItem::close_window(app, None)?)
        .build()?;

    let docs = MenuItemBuilder::with_id(
        "help.docs",
        format!("{} Documentation", identity::DISPLAY_NAME),
    )
    .build(app)?;
    let help: Submenu<Wry> = add_items(
        SubmenuBuilder::new(app, "Help"),
        &command_items(app, Section::Help)?,
    )
    .separator()
    .item(&docs)
    .build()?;

    MenuBuilder::new(app)
        .items(&[
            &app_menu, &file, &edit, &view, &mailbox, &message, &window, &help,
        ])
        .build()
}

/// Menu (and tray) item activations.
pub fn on_event(app: &AppHandle, shared: &Shared, id: &str) {
    if let Some(rest) = id.strip_prefix("cmd.") {
        let wire = rest.split('.').next().unwrap_or(rest);
        let Some(command) = ShellCommand::parse(wire) else {
            return;
        };
        let ui_ready = main_window::current(app, shared).is_some_and(|(_, v)| v.ui_ready);
        if command == ShellCommand::Settings && !ui_ready {
            home::show(app, shared, Some("settings"));
            return;
        }
        if !main_window::dispatch(app, shared, command) && command == ShellCommand::Settings {
            home::show(app, shared, Some("settings"));
        }
        return;
    }
    match id {
        "host_settings" => home::show(app, shared, Some("settings")),
        "servers" => home::show(app, shared, Some("servers")),
        "reload" => {
            if let Some((w, v)) = main_window::current(app, shared) {
                let _ = w.navigate(v.origin.root_url());
            }
        }
        "quit" => lifecycle::quit(app, shared),
        "help.docs" => {
            let _ = crate::commands::open_docs("desktop".into());
        }
        _ => crate::tray::on_menu_event(app, shared, id),
    }
}
