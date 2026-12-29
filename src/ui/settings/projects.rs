//! Folder browser and project-folder management rows for Settings and folder pickers.

use std::rc::Rc;

use crate::i18n::tr_args;
use crate::i18n::{Tr, tr, tr_args_string, tr_string};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::rows::{RowIconTone, named_row, note, row_ghost_icon_button};
use crate::ui::{
    button::{NavFocusable, Size, Variant, button, glyph_tile, small_icon_button, tile_row},
    icons::{Icon, icon},
    status::project_mark,
    text::{STRONG, Type, label, path_line},
    tokens::TILE,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub name: SharedString,
    pub path: SharedString,
    pub repository: bool,
    pub project: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Listing {
    pub at: Option<SharedString>,
    pub up: Option<SharedString>,
    pub folders: Vec<Folder>,
    pub unreadable: Option<SharedString>,
    pub not_project: bool,
}

#[derive(Clone, Copy)]
pub struct FolderBrowser<Said, Open, Take> {
    pub listing: Said,
    pub on_open: Open,
    pub on_take: Take,
}

impl From<icebow_proto::FolderListing> for Listing {
    fn from(said: icebow_proto::FolderListing) -> Self {
        let folder = |entry: icebow_proto::FolderEntry| Folder {
            name: entry.name.into(),
            path: entry.path.into(),
            repository: entry.repository,
            project: entry.project,
        };
        Self {
            at: said.at.map(Into::into),
            up: said.up.map(Into::into),
            folders: said.folders.into_iter().map(folder).collect(),
            unreadable: said.unreadable.map(Into::into),
            not_project: said.not_project,
        }
    }
}

fn named(path: &str) -> SharedString {
    let name = path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().filter(|name| !name.is_empty());
    SharedString::from(name.unwrap_or(path).to_owned())
}

/// Type-erased handle for [`FolderBrowser`] shared across non-generic picker and settings views.
#[derive(Clone, Copy)]
pub(crate) struct ErasedFolderBrowser {
    listing: Stored<Rc<dyn Fn() -> Option<Listing>>>,
    on_open: Stored<Rc<dyn Fn(Option<SharedString>)>>,
    on_take: Stored<Rc<dyn Fn(SharedString)>>,
}

impl ErasedFolderBrowser {
    pub(crate) fn open(&self, path: Option<SharedString>) {
        self.on_open.get()(path);
    }

    pub(crate) fn build(self, on_leave: impl Fn() + Copy + 'static) -> View {
        build_folder_browser(self, stored(Rc::new(on_leave)), None, true)
    }

    pub(crate) fn build_with_after_take(
        self,
        on_leave: impl Fn() + Copy + 'static,
        on_after_take: impl Fn() + Copy + 'static,
    ) -> View {
        build_folder_browser(self, stored(Rc::new(on_leave)), Some(stored(Rc::new(on_after_take))), true)
    }

    pub(crate) fn build_any(self, on_leave: impl Fn() + Copy + 'static) -> View {
        build_folder_browser(self, stored(Rc::new(on_leave)), None, false)
    }
}

impl<Said, Open, Take> FolderBrowser<Said, Open, Take>
where
    Said: Fn() -> Option<Listing> + Copy + 'static,
    Open: Fn(Option<SharedString>) + Copy + 'static,
    Take: Fn(SharedString) + Copy + 'static,
{
    pub(crate) fn erase(self) -> ErasedFolderBrowser {
        let Self { listing, on_open, on_take } = self;
        ErasedFolderBrowser {
            listing: stored(Rc::new(listing)),
            on_open: stored(Rc::new(on_open)),
            on_take: stored(Rc::new(on_take)),
        }
    }

    pub fn build_any(self, on_leave: impl Fn() + Copy + 'static) -> View {
        self.erase().build_any(on_leave)
    }
}

fn build_folder_browser(
    browser: ErasedFolderBrowser,
    on_leave: Stored<Rc<dyn Fn()>>,
    on_after_take: Option<Stored<Rc<dyn Fn()>>>,
    projects_only: bool,
) -> View {
    let ErasedFolderBrowser { listing, on_open, on_take } = browser;
    let listing = move || listing.get()();
    let on_open = move |path| on_open.get()(path);
    let on_leave_fn = move || on_leave.get()();
    let at = move || listing().and_then(|listing| listing.at);
    let can_take =
        move || listing().is_some_and(|listing| listing.at.is_some() && (!projects_only || !listing.not_project));
    let back = move || match listing() {
        Some(Listing { at: Some(_), up, .. }) => on_open(up),
        Some(Listing { at: None, .. }) | None => on_leave_fn(),
    };
    let heading = move || at().map_or_else(|| tr("app.settings_projects.choose_a_folder"), |at| named(&at));
    let top = view()
        .flex_row()
        .items_center()
        .gap_1()
        .px_0p5()
        .child(small_icon_button(Icon::Back, || tr("app.line_file_browser.back")).on_press(back).nav_focus_in_scope(
            1,
            10,
            false,
            move || {
                back();
                true
            },
        ))
        .child(
            label(heading, Type::Meta)
                .number_of_lines(1)
                .flex_1()
                .min_w(px(0.0))
                .font_weight(STRONG)
                .text_color(crate::ui::paint::MUTED_FG),
        );
    let folder = move |folder: ReadSignal<Folder>, _| {
        let path = folder.with_untracked(|folder| folder.path.clone());
        let glyph = if folder.with_untracked(|folder| folder.repository) { Icon::Branch } else { Icon::Folder };
        let under = when(
            move || folder.with(|folder| folder.project),
            || label(Tr("app.settings_projects.a_project_already"), Type::Meta).text_color(crate::ui::paint::MUTED_FG),
        );
        let opens = view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::ChevronRight, 16.0));
        let path_nav = path.clone();
        tile_row(glyph_tile(glyph), move || folder.with(|folder| folder.name.clone()), under, opens)
            .on_press(move || on_open(Some(path.clone())))
            .nav_focus_in_scope(2, 20, false, move || {
                on_open(Some(path_nav.clone()));
                true
            })
    };
    let quiet = |says: SharedString| {
        label(says, Type::Step).px_1p5().py_1().text_pretty().text_color(crate::ui::paint::MUTED_FG)
    };
    let body = dynamic(move || match listing() {
        None => quiet(tr("app.panels_background.looking")).into_element(),
        Some(Listing { unreadable: Some(why), .. }) => quiet(why).into_element(),
        Some(Listing { folders, .. }) if folders.is_empty() => {
            quiet(tr("app.settings_projects.no_folders_in_here")).into_element()
        }
        Some(_) => {
            let folders = move || listing().map(|listing| listing.folders).unwrap_or_default();
            scroll()
                .max_h(px(320.0))
                .label(Tr("app.settings_projects.folders"))
                .child(view().gap_0p5().child(each(folders, |folder: &Folder| folder.path.clone(), folder)))
                .into_element()
        }
    });
    let take = when(can_take, move || {
        let says = move || {
            let already = listing().is_some_and(|listing| {
                let at = listing.at.clone();
                listing.up.is_some() && at.is_some_and(|at| listing.folders.iter().any(|f| f.path == at && f.project))
            });
            SharedString::from(if already {
                tr_string("app.settings_projects.add_it_again")
            } else {
                tr_args_string(
                    "app.settings_projects.add_name",
                    &[("name", &at().map(|at| named(&at)).unwrap_or_default())],
                )
            })
        };
        let take_current = move || {
            if let Some(at) = at() {
                let take = on_take.get();
                let after = on_after_take.map_or_else(|| on_leave.get(), |after| after.get());
                take(at);
                after();
            }
        };
        view().pt_1().child(
            button(Variant::Primary, Size::Md, says)
                .max_w(relative(1.0))
                .on_press(take_current)
                .nav_focus_ring_in_scope_when(3, 10, false, can_take, move || {
                    take_current();
                    true
                }),
        )
    });
    view().gap_1().child(top).child(body).child(take)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    pub key: SharedString,
    pub name: SharedString,
    pub path: SharedString,
}

#[derive(Clone, Copy)]
pub struct Projects<List, Here, Remove, Add, Said, Open, Take> {
    pub projects: List,
    pub here: Here,
    pub browsed: bool,
    pub on_remove: Remove,
    pub on_add: Add,
    pub browser: FolderBrowser<Said, Open, Take>,
}

type RemoveProjectFn = Stored<Rc<dyn Fn(&SharedString)>>;

struct ProjectsInner {
    projects: Stored<Rc<dyn Fn() -> Vec<Kept>>>,
    here: Stored<Rc<dyn Fn() -> bool>>,
    browsed: bool,
    on_remove: RemoveProjectFn,
    on_add: Stored<Rc<dyn Fn()>>,
    browser: ErasedFolderBrowser,
}

impl<List, Here, Remove, Add, Said, Open, Take> Projects<List, Here, Remove, Add, Said, Open, Take>
where
    List: Fn() -> Vec<Kept> + Copy + 'static,
    Here: Fn() -> bool + Copy + 'static,
    Remove: Fn(&SharedString) + Copy + 'static,
    Add: Fn() + Copy + 'static,
    Said: Fn() -> Option<Listing> + Copy + 'static,
    Open: Fn(Option<SharedString>) + Copy + 'static,
    Take: Fn(SharedString) + Copy + 'static,
{
    pub fn rows(self) -> View {
        let Self { projects, here, browsed, on_remove, on_add, browser } = self;
        build_projects_rows(ProjectsInner {
            projects: stored(Rc::new(projects)),
            here: stored(Rc::new(here)),
            browsed,
            on_remove: stored(Rc::new(on_remove)),
            on_add: stored(Rc::new(on_add)),
            browser: browser.erase(),
        })
    }
}

fn build_projects_rows(inner: ProjectsInner) -> View {
    let ProjectsInner { projects, here, browsed, on_remove, on_add, browser } = inner;
    let projects = move || projects.get()();
    let here = move || here.get()();
    let on_remove = move |key: &SharedString| on_remove.get()(key);
    let on_add = move || on_add.get()();
    let browsing = signal(false);
    let project = move |kept: ReadSignal<Kept>, _| {
        let key = kept.with_untracked(|kept| kept.key.clone());
        let name = move || kept.with(|kept| kept.name.clone());
        let key_nav = key.clone();
        let remove = row_ghost_icon_button(
            || Icon::Trash,
            RowIconTone::Danger,
            || false,
            || tr("common.remove"),
            move || tr_args("app.line_session_picker.remove_name", &[("name", &name())]),
        )
        .disabled(move || !here())
        .on_press(move || on_remove(&key))
        .nav_focus_in_scope_when(2, 100, false, here, move || {
            on_remove(&key_nav);
            true
        });
        let mark = project_mark(&kept.with_untracked(|kept| kept.name.clone()), TILE);
        named_row(mark, name, path_line(move || kept.with(|kept| kept.path.clone())), remove)
    };
    let none = when(move || projects().is_empty(), || note(tr("app.line_picker.no_projects_yet")));
    let away = when(move || !here(), || note(tr("app.settings_projects.away_just_now_its_projects_can_be_change")));
    let add = dynamic(move || {
        if browsing.get() {
            return view()
                .mt_1()
                .p_1p5()
                .rounded(crate::ui::paint::CORNER_MD)
                .bg(|| theme().muted.opacity(0.45))
                .child(browser.build(move || browsing.set(false)))
                .into_element();
        }
        let start = move || {
            if browsed {
                browser.open(None);
                browsing.set(true);
            } else {
                on_add();
            }
        };
        let add = tile_row(glyph_tile(Icon::Plus), tr("app.line_picker.add_a_folder"), None::<View>, view())
            .disabled(move || !here())
            .disabled_style(|s| s.opacity(0.55))
            .on_press(start)
            .nav_focus_in_scope_when(2, 120, false, here, move || {
                start();
                true
            });
        view().mx(px(-6.0)).child(add).into_element()
    });
    view()
        .gap_1()
        .child(none)
        .child(view().child(each(projects, |kept: &Kept| kept.key.clone(), project)))
        .child(away)
        .child(add)
}
