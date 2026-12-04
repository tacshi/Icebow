mod activity;
mod background;
mod canvas;
mod file;
mod github;
mod history;
mod looking;
mod notices;
mod palette;
mod requests;
mod review;
mod sessions;
mod settings;
mod simulator;
mod stage;
mod terminal;
mod tray;

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) use notices::hear as hear_notices;
pub(crate) use sessions::sessions;

pub(crate) fn start(show: impl Fn() + Copy + 'static) -> crate::desk::Desk {
    terminal::emulators();
    let desk = crate::desk::Desk::start();
    crate::ui::tell_projects_apart(move || desk.project_names());
    notices::watch(desk, show);
    crate::presence::watch(desk, show);
    desk
}
