//! The app's own styled controls (DESIGN.md, "The `ui` layer"). Screens are built from these and
//! from layout, and style nothing themselves: a look a screen needs becomes a variant here first.
//!
//! What is shown to the rest of the app is what a screen is built from. The smaller controls
//! those are made of stay here, and are all on show in this layer's own page, the gallery.
//!
//! The files here are the design's values (tokens, type, motion, glyphs) and the controls and
//! parts drawn from them, which use one another freely. A piece that belongs to one part lives
//! in that part's folder: the QR code under the devices list, where nothing else sees it, the
//! computers a device sees beside it, and the folder picker under the Line, whose button opens
//! it.

mod button;
mod chip;
mod devices;
mod gallery;
mod icons;
mod layout;
mod line;
mod motion;
mod open;
mod session;
mod settings;
mod status;
mod text;
mod tokens;

pub(crate) use button::{
    Size, Updates, Variant, button, foot_icon_button, small_icon_button, tile_row, update_button, way_button,
};
pub(crate) use chip::{ResultKind, agent_chip, place_mark, result_chip, suggestion, where_chip};
pub(crate) use devices::{Computer, ComputerPicker, Devices, Paired, pairing};
pub(crate) use gallery::gallery;
pub(crate) use icons::Icon;
pub(crate) use layout::{
    BAR, bar, column_list, feed, fold, for_form, frame, group, home, listing, notice, panes, result_frame, row,
    side_list, stack, stacked, toast, waiting,
};
pub(crate) use line::{
    Adding, AgentPicker, Along, COMMANDS_OFFERED, Choosable, Folder, FolderBrowser, Line, Listing, Offer, Place,
    SESSIONS_OFFERED, Stop, Taker, WherePicker, along_row, attach_button, offer_list, options_menu,
};
pub(crate) use open::open_in;
pub(crate) use session::{
    Act, SessionRow, Step, Waiting, answer, offering, picture, request_card, said, step_list, waiting_list,
};
pub(crate) use settings::{
    Allowance, Part, Pick, Way, allowances, group_of, kept_field, listed, note, part_head, pick, row_button, segmented,
    setting, settings_frame, swatches, ways,
};
pub(crate) use status::Tone;
pub(crate) use text::path_line;
pub(crate) use tokens::Brand;
