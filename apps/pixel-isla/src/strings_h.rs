//! Words of the tanda H features (desktop widgets, phone page, night light, export),
//! now backed by the common 8-language catalog in `crate::strings`.

use pixel_config::Language;

pub use crate::strings::TandaH;

#[must_use]
pub fn text() -> &'static TandaH {
    crate::strings::tanda_h()
}

#[must_use]
#[allow(dead_code)]
pub fn text_in(lang: Language) -> &'static TandaH {
    crate::strings::tanda_h_in(lang)
}
