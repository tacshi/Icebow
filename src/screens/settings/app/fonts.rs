//! Choosing the fonts Icebow's words are drawn in.

use nsh_core::prelude::*;

use crate::desk::Desk;

/// The rows that choose the Latin font and the Chinese, Japanese and Korean one.
pub(super) fn font_rows(_desk: Desk) -> impl IntoElement {
    view()
}
