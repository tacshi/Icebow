mod activity;
mod canvas;
mod github;
mod looking;
mod notices;
mod palette;
mod panels;
mod preview;
mod sessions;
mod settings;
mod simulator;
mod stage;
mod terminal;
mod tray;

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) use notices::hear as hear_notices;
pub(crate) use sessions::sessions;
#[cfg(test)]
pub(crate) use terminal::emulators as terminal_emulators;

pub(crate) fn start(show: impl Fn() + Copy + 'static) -> crate::desk::Desk {
    terminal::emulators();
    let desk = crate::desk::Desk::start();
    crate::ui::tell_projects_apart(move || desk.hosts().iter().flat_map(crate::host::Host::project_names).collect());
    crate::ui::show_project_logos(move || desk.hosts().iter().flat_map(crate::host::Host::project_logos).collect());
    notices::watch(desk, show);
    crate::presence::watch(desk, show);
    desk
}
