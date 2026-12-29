use crate::{
    api::MCP_URL,
    settings::{Launch, Settings},
    worker::{self, Action, Status, Update},
};
use nwg::{Button, CheckBox, CheckBoxState, Event, Label, MenuItem, NwgError, TextInput, Window};
use std::{cell::Cell, env, path::PathBuf, rc::Rc, sync::mpsc, thread};

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    nwg::init()?;
    let mut font = nwg::Font::default();
    nwg::Font::builder()
        .family("Segoe UI")
        .size_absolute(14)
        .build(&mut font)?;
    nwg::Font::set_global_default(Some(font));
    let path = PathBuf::from(env::var_os("LOCALAPPDATA").ok_or("Cannot find Local AppData.")?)
        .join("daRPC")
        .join("tray.json");
    let settings =
        Settings::load(&path).map_err(|e| format!("Cannot read {}. {e}", path.display()))?;
    let ui = Rc::new(Ui::build(settings)?);
    let notice = ui.notice.sender();
    let (commands, inbox) = mpsc::channel();
    let (outbox, updates) = mpsc::channel();
    let task = thread::Builder::new()
        .name("tray-server".into())
        .spawn(move || {
            worker::run(path, inbox, |update| {
                if outbox.send(update).is_ok() {
                    notice.notice();
                }
            });
        })?;
    let app = Rc::clone(&ui);
    let actions = commands.clone();
    let handler =
        nwg::full_bind_event_handler(&ui.window.handle, move |event, data, handle| match event {
            Event::OnWindowClose => {
                if let nwg::EventData::OnWindowClose(close) = data {
                    close.close(false);
                }
                app.window.set_visible(false);
            }
            Event::OnMousePress(nwg::MousePressEvent::MousePressLeftUp)
                if handle == app.tray.handle =>
            {
                app.show()
            }
            Event::OnContextMenu if handle == app.tray.handle => {
                let (x, y) = nwg::GlobalCursor::position();
                app.menu.popup(x, y);
            }
            Event::OnNotice => {
                for update in updates.try_iter() {
                    app.update(update);
                }
            }
            Event::OnButtonClick | Event::OnMenuItemSelected => app.click(handle, &actions),
            _ => {}
        });
    ui.show();
    nwg::dispatch_thread_events();
    nwg::unbind_event_handler(&handler);
    let _ = commands.send(Action::Quit);
    task.join()
        .map_err(|_| "The server worker stopped unexpectedly.")?;
    Ok(())
}

struct Ui {
    window: Window,
    notice: nwg::Notice,
    tray: nwg::TrayNotification,
    menu: nwg::Menu,
    open: MenuItem,
    quick_launch: MenuItem,
    quick_copy: MenuItem,
    quit: MenuItem,
    idle: nwg::Icon,
    ready: nwg::Icon,
    _heading: nwg::Font,
    _labels: Vec<Label>,
    state: Label,
    message: Label,
    start: Button,
    copy: Button,
    game: TextInput,
    browse: Button,
    maps: TextInput,
    folder: Button,
    endpoint: TextInput,
    cursor: CheckBox,
    intro: CheckBox,
    notice_skip: CheckBox,
    multiple: CheckBox,
    items: CheckBox,
    alerts: CheckBox,
    save: Button,
    launch: Button,
    exit: Button,
    busy: Cell<bool>,
    status: Cell<Status>,
}

impl Ui {
    fn build(settings: Settings) -> Result<Self, NwgError> {
        let idle = nwg::Icon::from_bin(include_bytes!("../assets/idle.png"))?;
        let ready = nwg::Icon::from_bin(include_bytes!("../assets/ready.png"))?;
        let mut window = Window::default();
        Window::builder()
            .title("daRPC")
            .icon(Some(&idle))
            .size((540, 508))
            .center(true)
            .flags(nwg::WindowFlags::WINDOW | nwg::WindowFlags::MINIMIZE_BOX)
            .build(&mut window)?;
        let notice = nwg::Notice::create(&window)?;
        let mut tray = nwg::TrayNotification::default();
        nwg::TrayNotification::builder()
            .parent(&window)
            .icon(Some(&idle))
            .tip(Some("daRPC"))
            .build(&mut tray)?;
        let mut menu = nwg::Menu::default();
        nwg::Menu::builder()
            .parent(&window)
            .popup(true)
            .build(&mut menu)?;
        let item = |text: &str| {
            let mut control = MenuItem::default();
            MenuItem::builder()
                .parent(&menu)
                .text(text)
                .build(&mut control)?;
            Ok::<_, NwgError>(control)
        };
        let mut heading = nwg::Font::default();
        nwg::Font::builder()
            .family("Segoe UI")
            .size_absolute(18)
            .weight(600)
            .build(&mut heading)?;
        let label = |y, text: &str, bold| {
            let mut control = Label::default();
            Label::builder()
                .parent(&window)
                .text(text)
                .position((20, y))
                .size((if bold { 355 } else { 500 }, 24))
                .font(bold.then_some(&heading))
                .build(&mut control)?;
            Ok::<_, NwgError>(control)
        };
        let button = |x, y, width, text: &str| {
            let mut control = Button::default();
            Button::builder()
                .parent(&window)
                .text(text)
                .position((x, y))
                .size((width, 32))
                .build(&mut control)?;
            Ok::<_, NwgError>(control)
        };
        let input = |y, text: &str, hint: &str, width| {
            let mut control = TextInput::default();
            TextInput::builder()
                .parent(&window)
                .position((20, y))
                .size((width, 28))
                .text(text)
                .placeholder_text(Some(hint))
                .build(&mut control)?;
            Ok::<_, NwgError>(control)
        };
        let check = |x, y, text: &str, checked| {
            let mut control = CheckBox::default();
            CheckBox::builder()
                .parent(&window)
                .position((x, y))
                .size((245, 23))
                .text(text)
                .check_state(if checked {
                    CheckBoxState::Checked
                } else {
                    CheckBoxState::Unchecked
                })
                .build(&mut control)?;
            Ok::<_, NwgError>(control)
        };
        let game = settings.launch;
        let ui = Self {
            state: label(16, "Checking MCP…", true)?,
            start: button(392, 14, 128, "Start MCP")?,
            copy: button(392, 52, 128, "Copy MCP URL")?,
            _labels: vec![
                label(56, MCP_URL, true)?,
                label(
                    88,
                    "Local apps can read and control clients while MCP is on.",
                    false,
                )?,
                label(125, "Dark Ages", true)?,
                label(195, "Maps folder  (optional)", false)?,
                label(259, "Game server  (optional)", false)?,
                label(
                    476,
                    "Closing this window keeps daRPC in the system tray.",
                    false,
                )?,
            ],
            game: input(153, &game.client_path, "Select Darkages.exe", 392)?,
            browse: button(422, 151, 98, "Browse…")?,
            maps: input(218, &settings.maps, "Detect automatically", 392)?,
            folder: button(422, 216, 98, "Browse…")?,
            endpoint: input(
                282,
                game.server.as_deref().unwrap_or_default(),
                "Use the game's default server, or enter host:port",
                500,
            )?,
            cursor: check(
                274,
                378,
                "Fix cursor flicker (experimental)",
                game.fix_cursor,
            )?,
            intro: check(20, 322, "Skip intro video", game.skip_intro)?,
            notice_skip: check(274, 322, "Skip title notice", game.skip_notice)?,
            multiple: check(20, 350, "Allow multiple clients", game.allow_multiple)?,
            items: check(
                274,
                350,
                "Show ground items with Alt",
                game.show_items_with_alt,
            )?,
            alerts: check(20, 378, "Skip exchange alerts", game.skip_exchange_alerts)?,
            message: label(407, "Launch Client starts MCP and opens the game.", false)?,
            exit: button(20, 437, 80, "Quit")?,
            save: button(222, 437, 140, "Save settings")?,
            launch: button(370, 437, 150, "Launch Client")?,
            quick_launch: item("Launch Client")?,
            open: item("Show settings")?,
            quick_copy: item("Copy MCP URL")?,
            quit: item("Quit daRPC")?,
            window,
            notice,
            tray,
            menu,
            idle,
            ready,
            _heading: heading,
            busy: Cell::new(false),
            status: Cell::new(Status {
                connected: None,
                owned: false,
            }),
        };
        ui.start.set_enabled(false);
        ui.copy.set_enabled(false);
        ui.quick_copy.set_enabled(false);
        Ok(ui)
    }

    fn show(&self) {
        self.window.set_visible(true);
        self.window.restore();
        self.window.set_focus();
    }

    fn settings(&self) -> Settings {
        let checked = |c: &CheckBox| c.check_state() == CheckBoxState::Checked;
        let server = self.endpoint.text().trim().to_owned();
        Settings {
            maps: self.maps.text().trim().to_owned(),
            launch: Launch {
                client_path: self.game.text().trim().to_owned(),
                server: (!server.is_empty()).then_some(server),
                fix_cursor: checked(&self.cursor),
                skip_intro: checked(&self.intro),
                skip_notice: checked(&self.notice_skip),
                allow_multiple: checked(&self.multiple),
                show_items_with_alt: checked(&self.items),
                skip_exchange_alerts: checked(&self.alerts),
            },
        }
    }

    fn browse_path(&self, maps: bool) -> Result<(), NwgError> {
        let mut dialog = nwg::FileDialog::default();
        let builder = nwg::FileDialog::builder();
        let (builder, input) = if maps {
            (
                builder
                    .title("Choose the Maps folder")
                    .action(nwg::FileDialogAction::OpenDirectory),
                &self.maps,
            )
        } else {
            (
                builder
                    .title("Choose Darkages.exe")
                    .action(nwg::FileDialogAction::Open)
                    .filters("Programs (*.exe)|*.exe"),
                &self.game,
            )
        };
        builder.build(&mut dialog)?;
        if dialog.run(Some(&self.window)) {
            let path = dialog.get_selected_item()?;
            input.set_text(&path.to_string_lossy());
        }
        Ok(())
    }

    fn click(&self, h: nwg::ControlHandle, commands: &mpsc::Sender<Action>) {
        if h == self.quit.handle || h == self.exit.handle {
            nwg::stop_thread_dispatch();
        } else if h == self.open.handle {
            self.show();
        } else if h == self.copy.handle || h == self.quick_copy.handle {
            nwg::Clipboard::set_data_text(&self.window, MCP_URL);
            self.message
                .set_text("Paste the URL into a Streamable HTTP MCP connection.");
        } else if h == self.browse.handle || h == self.folder.handle {
            if let Err(error) = self.browse_path(h == self.folder.handle) {
                self.error(&error.to_string());
            }
        } else if !self.busy.get() {
            let (action, message) = if h == self.start.handle {
                if self.status.get().owned {
                    (Action::Stop, "Stopping MCP…")
                } else {
                    (Action::Start(self.settings()), "Starting MCP…")
                }
            } else if h == self.save.handle {
                (Action::Save(self.settings()), "Saving settings…")
            } else if h == self.launch.handle || h == self.quick_launch.handle {
                (Action::Launch(self.settings()), "Launching Dark Ages…")
            } else {
                return;
            };
            if commands.send(action).is_ok() {
                self.message.set_text(message);
                self.set_busy(true);
            } else {
                self.error("The server worker stopped. Restart daRPC.");
            }
        }
    }

    fn error(&self, text: &str) {
        self.show();
        nwg::modal_error_message(&self.window, "daRPC", text);
    }

    fn set_busy(&self, busy: bool) {
        self.busy.set(busy);
        let status = self.status.get();
        self.start
            .set_enabled(!busy && (status.owned || status.connected.is_none()));
        self.launch.set_enabled(!busy);
        self.quick_launch.set_enabled(!busy);
        self.save.set_enabled(!busy);
    }

    fn update(&self, update: Update) {
        match update {
            Update::Status(status) => {
                self.status.set(status);
                let active = status.connected.is_some();
                let text = match status.connected {
                    Some(n) => format!("MCP ready   ·   {n} connected"),
                    None => "MCP offline".into(),
                };
                self.state.set_text(&text);
                self.tray.set_tip(&format!("daRPC   ·   {text}"));
                let icon = if active { &self.ready } else { &self.idle };
                self.tray.set_icon(icon);
                self.window.set_icon(Some(icon));
                self.start.set_text(if status.owned {
                    "Stop MCP"
                } else if active {
                    "External server"
                } else {
                    "Start MCP"
                });
                self.copy.set_enabled(active);
                self.quick_copy.set_enabled(active);
                self.set_busy(self.busy.get());
            }
            Update::Done(result) => {
                self.set_busy(false);
                match result {
                    Ok(text) => self.message.set_text(&text),
                    Err(text) => {
                        self.message.set_text("Could not complete the request.");
                        self.error(&text);
                    }
                }
            }
        }
    }
}
