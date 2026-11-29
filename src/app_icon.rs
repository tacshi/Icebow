use crate::ui::Brand;

#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "macos")]
mod macos;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum AppIcon {
    #[default]
    Ink,
    Sea,
    Sun,
    Night,
}

impl AppIcon {
    pub(crate) const ALL: [AppIcon; 4] = [AppIcon::Ink, AppIcon::Sea, AppIcon::Sun, AppIcon::Night];

    pub(crate) fn key(self) -> &'static str {
        match self {
            AppIcon::Ink => "ink",
            AppIcon::Sea => "sea",
            AppIcon::Sun => "sun",
            AppIcon::Night => "night",
        }
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|icon| icon.key() == key)
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            AppIcon::Ink => "Ink",
            AppIcon::Sea => "Sea",
            AppIcon::Sun => "Sun",
            AppIcon::Night => "Night",
        }
    }

    pub(crate) fn colours(self) -> (Brand, Brand, Brand) {
        match self {
            AppIcon::Ink => (Brand::Ink, Brand::Paper, Brand::Live),
            AppIcon::Sea => (Brand::Sea, Brand::Paper, Brand::Sun),
            AppIcon::Sun => (Brand::Sun, Brand::Ink, Brand::Sea),
            AppIcon::Night => (Brand::Ink, Brand::Paper, Brand::Sun),
        }
    }
}

pub(crate) fn shown_on() -> Option<&'static str> {
    #[cfg(target_os = "macos")]
    return Some("The Dock shows it while Tern is open.");
    #[cfg(target_os = "ios")]
    return ios::offered().then_some("Your home screen shows it. Your phone tells you when it changes.");
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    None
}

pub(crate) fn show(icon: AppIcon) {
    #[cfg(target_os = "macos")]
    macos::show(icon);
    #[cfg(target_os = "ios")]
    ios::show(icon);
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let _ = icon;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_icon_reads_back_by_its_key_and_nothing_else_is_one() {
        for icon in AppIcon::ALL {
            assert_eq!(AppIcon::from_key(icon.key()), Some(icon));
        }
        assert_eq!(AppIcon::from_key("Ink"), None);
        assert_eq!(AppIcon::from_key(""), None);
    }
}
