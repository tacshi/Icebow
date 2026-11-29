use nsh_core::prelude::*;
use tern_proto::{Area, Call, Picture};

const WHOLE: u32 = 1600;
const AROUND: f64 = 24.0;
const SHARP: f64 = 2.0;

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Looking {
    picture: Option<Picture>,
    source: SharedString,
    before: SharedString,
    whole: bool,
    waiting: bool,
    refused: Option<SharedString>,
}

impl Looking {
    pub(crate) fn next(&self) -> Call {
        let Some(picture) = &self.picture else {
            return Call::Look { display: 0, view: None, width: WHOLE };
        };
        match picture.prompt.filter(|_| !self.whole) {
            Some(prompt) => {
                let view = around(prompt.area);
                Call::Look { display: prompt.display, view: Some(view), width: (view.width * SHARP).round() as u32 }
            }
            None => {
                let main = picture.displays.iter().position(|display| display.main).unwrap_or(0);
                Call::Look { display: main, view: None, width: WHOLE }
            }
        }
    }

    pub(crate) fn landing(&self, x: f64, y: f64) -> Option<Call> {
        let picture = self.picture.as_ref()?;
        if !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y) {
            return None;
        }
        let view = picture.view;
        Some(Call::Click { display: picture.display, x: view.x + x * view.width, y: view.y + y * view.height })
    }

    pub(crate) fn sources(&self) -> (SharedString, SharedString) {
        (self.source.clone(), self.before.clone())
    }

    pub(crate) fn size(&self) -> Option<(f64, f64)> {
        self.picture.as_ref().map(|picture| (f64::from(picture.width), f64::from(picture.height)))
    }

    pub(crate) fn locked(&self) -> bool {
        self.picture.as_ref().is_some_and(|picture| picture.locked)
    }

    pub(crate) fn asked(&self) -> bool {
        self.picture.as_ref().is_some_and(|picture| picture.prompt.is_some())
    }

    pub(crate) fn whole(&self) -> bool {
        self.whole
    }

    pub(crate) fn waiting(&self) -> bool {
        self.waiting
    }

    pub(crate) fn refused(&self) -> Option<SharedString> {
        self.refused.clone()
    }

    pub(crate) fn choose_whole(&mut self, whole: bool) {
        self.whole = whole;
    }

    pub(crate) fn asking(&mut self) {
        self.waiting = true;
    }

    pub(crate) fn lost(&mut self) {
        self.waiting = false;
    }

    pub(crate) fn shown(&mut self, picture: Picture) {
        self.before =
            std::mem::replace(&mut self.source, format!("data:image/jpeg;base64,{}", picture.jpeg.base64()).into());
        self.picture = Some(picture);
        self.waiting = false;
        self.refused = None;
    }

    pub(crate) fn refuse(&mut self, why: SharedString) {
        self.waiting = false;
        self.refused = Some(why);
    }
}

fn around(area: Area) -> Area {
    Area {
        x: area.x - AROUND,
        y: area.y - AROUND,
        width: area.width + 2.0 * AROUND,
        height: area.height + 2.0 * AROUND,
    }
}

#[cfg(test)]
mod tests {
    use tern_proto::{Bytes, Display, Prompt};

    use super::*;

    fn picture(prompt: Option<Prompt>) -> Picture {
        let main = Display { width: 1512.0, height: 982.0, main: true };
        let other = Display { width: 1280.0, height: 1440.0, main: false };
        Picture {
            displays: vec![other, main],
            display: 1,
            view: Area { x: 0.0, y: 0.0, width: 1512.0, height: 982.0 },
            jpeg: Bytes(vec![0xff, 0xd8]),
            width: 1600,
            height: 1039,
            locked: false,
            prompt,
        }
    }

    #[test]
    fn the_first_look_is_at_the_display_with_the_menu_bar() {
        assert_eq!(Looking::default().next(), Call::Look { display: 0, view: None, width: WHOLE });
    }

    #[test]
    fn while_the_system_asks_the_picture_is_of_its_question_unless_the_whole_screen_was_chosen() {
        let question = Prompt { display: 1, area: Area { x: 551.0, y: 114.0, width: 410.0, height: 358.0 } };
        let mut looking = Looking::default();
        looking.shown(picture(Some(question)));
        let Call::Look { display: 1, view: Some(view), width } = looking.next() else { panic!("{:?}", looking.next()) };
        assert_eq!(view, Area { x: 527.0, y: 90.0, width: 458.0, height: 406.0 });
        assert_eq!(width, 916);
        looking.choose_whole(true);
        assert_eq!(looking.next(), Call::Look { display: 1, view: None, width: WHOLE });
        looking.choose_whole(false);
        looking.shown(picture(None));
        assert_eq!(looking.next(), Call::Look { display: 1, view: None, width: WHOLE });
    }

    #[test]
    fn a_press_lands_where_the_picture_shows_it() {
        let mut looking = Looking::default();
        assert_eq!(looking.landing(0.5, 0.5), None);
        let mut shown = picture(None);
        shown.view = Area { x: 527.0, y: 90.0, width: 458.0, height: 406.0 };
        looking.shown(shown);
        assert_eq!(looking.landing(0.5, 0.25), Some(Call::Click { display: 1, x: 756.0, y: 191.5 }));
        assert_eq!(looking.landing(1.2, 0.5), None);
    }

    #[test]
    fn a_picture_is_shown_over_the_one_before_it_until_it_has_loaded() {
        let mut looking = Looking::default();
        looking.asking();
        looking.shown(picture(None));
        let first = looking.sources().0;
        assert!(first.starts_with("data:image/jpeg;base64,/9g"));
        assert!(!looking.waiting());
        looking.shown(picture(None));
        assert_eq!(looking.sources().1, first);
    }
}
