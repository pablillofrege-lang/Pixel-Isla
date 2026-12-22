//! Drawing of the own Start:
//! everything is laid out in DIPs from the panel's corner.

use anyhow::Result;
use pixel_config::{BarPosition, StartPin};
use pixel_core::start_pins;
use windows::{
    UI::Color,
    Win32::Graphics::Direct2D::{
        Common::{D2D_RECT_F, D2D1_COLOR_F},
        D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ELLIPSE,
    },
};
use windows_numerics::Vector2;

use super::{
    ClickZone, EntryKind, NameEdit, PowerAction, SearchResults, StartClick, StartEntry, StartMenu,
    StartTile, StartView, app_actions, start_morph_side,
};
use crate::{
    bar::menu::{self, MenuEntry},
    gfx::{Canvas, TextStyle, themed, ui_surface},
};

const BG_PANEL: Color = grey(252, 11, 11, 12);
const BG_SEARCH: Color = grey(255, 18, 18, 19);
/// The card, the avatar, a folder's square, and what is under the pointer.
const BG_CARD: Color = grey(255, 27, 27, 27);
const BG_HOVER: Color = grey(255, 40, 40, 41);
const BORDER_PANEL: Color = grey(255, 41, 41, 44);
const BORDER_PILL: Color = grey(255, 45, 44, 45);
const BORDER_FOOTER: Color = grey(255, 34, 34, 35);
const BORDER_CARD: Color = grey(255, 48, 48, 48);
const INK_PRIMARY: Color = grey(255, 239, 237, 232);
const INK_SECONDARY: Color = grey(255, 185, 182, 174);
/// The selected name of a folder, as Windows' own text boxes over black.
const BG_SELECTION: Color = grey(255, 11, 59, 97);
const INK_SELECTION: Color = grey(255, 143, 190, 225);

const fn grey(a: u8, r: u8, g: u8, b: u8) -> Color {
    Color {
        A: a,
        R: r,
        G: g,
        B: b,
    }
}

const PAD: f32 = 24.0;
const TITLE_X: f32 = 28.0;
const TITLE_CY: f32 = 94.2;
const PILL_TOP: f32 = 80.0;
const PILL_H: f32 = 27.2;
const FOOTER_H: f32 = 60.8;
const COLUMNS: usize = 6;
const GRID_TOP: f32 = 116.8;
const TILE_H: f32 = 91.2;
/// Where the list of every app starts and where it is cut when it scrolls.
const LIST_TOP: f32 = 105.6;
const LIST_CLIP: f32 = 109.0;
pub(super) const LIST_ROW_H: f32 = 38.4;
const LIST_HEADER_H: f32 = 36.8;
/// Room for a tile's name before it breaks into a second line.
const TILE_TEXT_W: f32 = 78.0;
const MENU_MIN_W: f32 = 206.0;

/// Everything the Start shows, apart from where the canvas is.
pub struct StartScene<'a> {
    pub view: StartView,
    pub query: &'a str,
    pub tiles: &'a [StartTile],
    pub all_apps: &'a [StartEntry],
    pub search: &'a SearchResults,
    pub selected_search: usize,
    pub scroll: f32,
    pub username: &'a str,
    pub power_open: bool,
    /// The zone under the pointer, of those this same painting gives.
    pub hovered: Option<usize>,
    pub start_pins: &'a [StartPin],
    pub bar_pins: &'a [String],
    pub menu: Option<&'a StartMenu>,
    pub name_edit: Option<&'a NameEdit>,
    /// Whether the blinking caret shows now.
    pub caret: bool,
    /// The tile being dragged, and the one it would join if let go now.
    pub dragged: Option<(usize, Option<usize>)>,
    pub anchor_dip: f32,
    pub position: BarPosition,
    pub panel: (f32, f32),
    pub progress: f32,
    pub dpi: f32,
}

/// The size of a tile in a panel `panel_w` wide.
pub(super) fn tile_size(panel_w: f32) -> (f32, f32) {
    ((panel_w - PAD * 2.0) / COLUMNS as f32, TILE_H)
}

/// Where the pointer drops a dragged tile, with `(x, y)` from the panel's corner.
pub(super) fn drop_at(
    (x, y): (f32, f32),
    panel_w: f32,
    scroll: f32,
    count: usize,
) -> start_pins::Drop {
    start_pins::drop_at(
        x - PAD,
        y - GRID_TOP + scroll,
        tile_size(panel_w),
        COLUMNS,
        count,
    )
}

/// The list of every app under its letters: the top of each app's row and each
/// letter with its top, from the start of the list, and how tall it is.
pub(super) struct AppList {
    pub rows: Vec<f32>,
    letters: Vec<(f32, String)>,
    height: f32,
}

fn heading_of(name: &str) -> String {
    match super::fold_search(name).chars().next() {
        Some(first) if first.is_alphabetic() => first.to_uppercase().collect(),
        _ => "#".to_owned(),
    }
}

pub(super) fn app_list(apps: &[StartEntry]) -> AppList {
    let mut list = AppList {
        rows: Vec::with_capacity(apps.len()),
        letters: Vec::new(),
        height: 0.0,
    };
    for app in apps {
        let letter = heading_of(&app.name);
        if list.letters.last().is_none_or(|(_, last)| *last != letter) {
            list.letters.push((list.height, letter));
            list.height += LIST_HEADER_H;
        }
        list.rows.push(list.height);
        list.height += LIST_ROW_H;
    }
    list
}

/// How far the view can scroll in a panel `panel_h` tall.
pub(super) fn max_scroll(
    view: StartView,
    tiles: &[StartTile],
    apps: &[StartEntry],
    panel_h: f32,
) -> f32 {
    let bottom = panel_h - FOOTER_H;
    let grid = |count: usize| GRID_TOP + count.div_ceil(COLUMNS) as f32 * TILE_H;
    let end = match view {
        StartView::Pinned => grid(tiles.len()),
        StartView::Folder(index) => match tiles.get(index) {
            Some(StartTile::Folder { apps, .. }) => grid(apps.len()),
            _ => 0.0,
        },
        StartView::AllApps => LIST_TOP + app_list(apps).height + 8.0,
    };
    (end - bottom).max(0.0)
}

/// Draws in DIPs, faded with the opening.
struct Pen<'a, 'b> {
    canvas: &'a Canvas<'b>,
    origin: (f32, f32),
    dpi: f32,
    alpha: f32,
}

impl Pen<'_, '_> {
    fn ink(&self, color: Color) -> Color {
        let color = themed(color);
        Color {
            A: (f32::from(color.A) * self.alpha).round() as u8,
            ..color
        }
    }

    /// A colour that does not follow the theme.
    fn ink_exact(&self, color: Color) -> Color {
        Color {
            A: (f32::from(color.A) * self.alpha).round() as u8,
            ..color
        }
    }

    fn style(&self, size: f32, bold: bool, color: Color) -> TextStyle {
        TextStyle {
            size: size * self.dpi,
            bold,
            mono: false,
            color: self.ink(color),
        }
    }

    fn fill(&self, [x, y, w, h]: [f32; 4], radius: f32, color: Color) -> Result<()> {
        let mut color = self.ink(color);
        if pixel_core::island::theme::surface_palette(ui_surface()).is_chroma {
            // The metal shows through every box.
            color.A = (f32::from(color.A) * 0.3).round() as u8;
        }
        self.fill_raw([x, y, w, h], radius, color)
    }

    fn fill_raw(&self, [x, y, w, h]: [f32; 4], radius: f32, color: Color) -> Result<()> {
        self.canvas.fill_rounded(
            (self.origin.0 + x) * self.dpi,
            (self.origin.1 + y) * self.dpi,
            w * self.dpi,
            h * self.dpi,
            radius * self.dpi,
            color,
        )
    }

    /// A border one pixel wide (at least), inside the rectangle.
    fn border(&self, [x, y, w, h]: [f32; 4], radius: f32, color: Color) -> Result<()> {
        let stroke = self.dpi.floor().max(1.0);
        self.canvas.stroke_rounded(
            ((self.origin.0 + x) * self.dpi).round() + stroke * 0.5,
            ((self.origin.1 + y) * self.dpi).round() + stroke * 0.5,
            (w * self.dpi).round() - stroke,
            (h * self.dpi).round() - stroke,
            (radius * self.dpi - stroke * 0.5).max(0.0),
            stroke,
            self.ink(color),
        )
    }

    fn width(&self, text: &str, style: TextStyle) -> f32 {
        self.canvas
            .measure(text, style, 4000.0)
            .map_or(0.0, |(w, _)| w / self.dpi)
    }

    /// One line whose middle is at `cy`, cut at `max_w`. Returns its width.
    fn text(&self, text: &str, style: TextStyle, x: f32, cy: f32, max_w: f32) -> f32 {
        let Ok((w, h)) = self.canvas.measure(text, style, max_w * self.dpi) else {
            return 0.0;
        };
        let _ = self.canvas.text(
            text,
            style,
            (self.origin.0 + x) * self.dpi,
            (self.origin.1 + cy) * self.dpi - h * 0.5,
            max_w * self.dpi,
        );
        w / self.dpi
    }

    fn centred(&self, text: &str, style: TextStyle, cx: f32, cy: f32, max_w: f32) {
        let w = self.width(text, style).min(max_w);
        self.text(text, style, cx - w * 0.5, cy, max_w);
    }

    /// The app's icon, or its letter on a square while there is none.
    fn badge(&self, entry: &StartEntry, x: f32, y: f32, size: f32) -> Result<()> {
        paint_entry_badge(
            self.canvas,
            entry,
            self.origin.0 + x,
            self.origin.1 + y,
            size,
            self.dpi,
            self.alpha,
        )
    }

    fn caret(&self, x: f32, cy: f32, height: f32) -> Result<()> {
        self.fill([x, cy - height * 0.5, 1.2, height], 0.0, INK_PRIMARY)
    }

    /// Runs `paint` with everything outside `top..bottom` cut.
    fn clipped(
        &self,
        top: f32,
        bottom: f32,
        width: f32,
        paint: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let clip = D2D_RECT_F {
            left: self.origin.0 * self.dpi,
            top: (self.origin.1 + top) * self.dpi,
            right: (self.origin.0 + width) * self.dpi,
            bottom: (self.origin.1 + bottom) * self.dpi,
        };
        // SAFETY: The pop below always matches this push.
        unsafe {
            self.canvas
                .dc()
                .PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED);
        }
        let result = paint();
        // SAFETY: Matches the push above, also after an error.
        unsafe { self.canvas.dc().PopAxisAlignedClip() };
        result
    }
}

/// The places that take the pointer, with the one under it.
struct Zones<'a> {
    list: &'a mut Vec<ClickZone>,
    hovered: Option<usize>,
    origin: (f32, f32),
}

impl Zones<'_> {
    /// Adds a zone and says whether the pointer is on it.
    fn add(&mut self, [x, y, w, h]: [f32; 4], action: StartClick) -> bool {
        let (left, top) = (self.origin.0 + x, self.origin.1 + y);
        self.list.push(ClickZone {
            rect: [left, top, left + w, top + h],
            action,
        });
        self.hovered == Some(self.list.len() - 1)
    }

    /// The same for a row that may be partly cut by the list's edges.
    fn add_cut(
        &mut self,
        [x, y, w, h]: [f32; 4],
        top: f32,
        bottom: f32,
        action: StartClick,
    ) -> bool {
        clamp_list_row_zone(y, h, top, bottom)
            .is_some_and(|(top, bottom)| self.add([x, top, w, bottom - top], action))
    }
}

/// Paints the Start at the point of its opening `scene.progress` (`0.0..=1.0`), and
/// leaves in `zones_out` what each place does. Shared by the window and the previews.
pub fn paint_start_menu(
    canvas: &Canvas<'_>,
    scene: &StartScene<'_>,
    zones_out: &mut Vec<ClickZone>,
) -> Result<()> {
    zones_out.clear();
    let dpi = scene.dpi;
    let m = start_morph_side(
        scene.position,
        scene.progress,
        scene.anchor_dip,
        scene.panel.0,
        scene.panel.1,
    );
    let pen = Pen {
        canvas,
        origin: (m.x, m.y),
        dpi,
        alpha: m.content_alpha,
    };
    let panel = [0.0, 0.0, m.width, m.height];
    canvas.fill_panel(
        m.x * dpi,
        m.y * dpi,
        m.width * dpi,
        m.height * dpi,
        m.radius * dpi,
        dpi,
        themed(BG_PANEL),
    )?;
    Pen { alpha: 1.0, ..pen }.border(panel, m.radius, BORDER_PANEL)?;
    if m.content_alpha <= 0.02 {
        return Ok(());
    }
    let mut zones = Zones {
        list: zones_out,
        hovered: scene.hovered,
        origin: pen.origin,
    };
    pen.clipped(0.0, m.height, m.width, || {
        let bottom = m.height - FOOTER_H;
        paint_search_box(&pen, scene, m.width)?;
        if scene.query.trim().is_empty() {
            match scene.view {
                StartView::Pinned => paint_pinned(&pen, &mut zones, scene, m.width, bottom)?,
                StartView::Folder(index) => {
                    paint_folder(&pen, &mut zones, scene, index, m.width, bottom)?;
                }
                StartView::AllApps => paint_all_apps(&pen, &mut zones, scene, m.width, bottom)?,
            }
        } else {
            paint_search(&pen, &mut zones, scene, m.width, bottom)?;
        }
        paint_footer(&pen, &mut zones, scene, m.width, bottom)?;
        if let Some(menu) = scene.menu {
            paint_menu(&pen, &mut zones, menu, (m.width, m.height))?;
        }
        Ok(())
    })
}

fn paint_search_box(pen: &Pen<'_, '_>, scene: &StartScene<'_>, width: f32) -> Result<()> {
    pen.fill([PAD, 22.4, width - PAD * 2.0, 41.6], 20.8, BG_SEARCH)?;
    let glass = pen.ink(INK_PRIMARY);
    let at = |x: f32, y: f32| ((pen.origin.0 + x) * pen.dpi, (pen.origin.1 + y) * pen.dpi);
    let (cx, cy) = at(46.4, 42.6);
    pen.canvas
        .stroke_circle(cx, cy, 5.6 * pen.dpi, 1.1 * pen.dpi, glass)?;
    let ((x1, y1), (x2, y2)) = (at(50.5, 46.7), at(53.8, 50.0));
    pen.canvas.line(x1, y1, x2, y2, 1.1 * pen.dpi, glass)?;

    let room = width - PAD - 20.0 - 70.4;
    let cy = 43.2;
    let mut caret = 65.0;
    if scene.query.is_empty() {
        let style = pen.style(15.0, false, INK_SECONDARY);
        let text = crate::strings::text().start_menu.search_placeholder;
        pen.text(text, style, 70.4, cy, room);
    } else {
        let style = pen.style(15.0, false, INK_PRIMARY);
        caret = 66.0 + pen.text(scene.query, style, 65.6, cy, room);
    }
    if scene.caret && scene.name_edit.is_none() {
        pen.caret(caret, cy, 19.0)?;
    }
    Ok(())
}

/// A pill with a border whose right end is at `right`. Returns its left end.
fn paint_pill(
    pen: &Pen<'_, '_>,
    zones: &mut Zones<'_>,
    label: &str,
    right: f32,
    action: StartClick,
) -> Result<f32> {
    let style = pen.style(12.5, true, INK_PRIMARY);
    let text_w = pen.width(label, style);
    let w = text_w + 28.8;
    let rect = [right - w, PILL_TOP, w, PILL_H];
    if zones.add(rect, action) {
        pen.fill(rect, PILL_H * 0.5, BG_CARD)?;
    }
    pen.border(rect, PILL_H * 0.5, BORDER_PILL)?;
    pen.text(label, style, right - w + 14.4, TITLE_CY - 1.0, text_w + 1.0);
    Ok(right - w)
}

fn paint_title(pen: &Pen<'_, '_>, title: &str) {
    let style = pen.style(14.0, true, INK_PRIMARY);
    pen.text(title, style, TITLE_X, TITLE_CY, 320.0);
}

fn paint_pinned(
    pen: &Pen<'_, '_>,
    zones: &mut Zones<'_>,
    scene: &StartScene<'_>,
    width: f32,
    bottom: f32,
) -> Result<()> {
    let st = &crate::strings::text().start_menu;
    paint_title(pen, st.pinned);
    paint_pill(
        pen,
        zones,
        st.all_apps,
        width - TITLE_X,
        StartClick::ToggleAllApps,
    )?;
    let (tile_w, tile_h) = tile_size(width);
    pen.clipped(GRID_TOP, bottom, width, || {
        for (i, tile) in scene.tiles.iter().enumerate() {
            let x = PAD + (i % COLUMNS) as f32 * tile_w;
            let y = GRID_TOP + (i / COLUMNS) as f32 * tile_h - scene.scroll;
            let rect = [x, y, tile_w, tile_h];
            let hovered = zones.add_cut(rect, GRID_TOP, bottom, StartClick::Tile(i));
            let lit = match scene.dragged {
                Some((_, into)) => into == Some(i),
                None => hovered,
            };
            if lit {
                pen.fill(rect, 8.0, BG_CARD)?;
            }
            match tile {
                StartTile::App(app) => paint_app_tile(pen, app, x, y, tile_w)?,
                StartTile::Folder { name, apps } => {
                    let square = [x + (tile_w - 36.0) * 0.5, y + 12.0, 36.0, 36.0];
                    pen.fill(square, 8.0, BG_CARD)?;
                    pen.border(square, 8.0, BORDER_PILL)?;
                    for (n, app) in apps.iter().take(4).enumerate() {
                        let (col, row) = ((n % 2) as f32, (n / 2) as f32);
                        pen.badge(
                            app,
                            square[0] + 7.0 + col * 11.6,
                            square[1] + 7.0 + row * 11.6,
                            10.4,
                        )?;
                    }
                    paint_tile_name(pen, name, x + tile_w * 0.5, y + 63.2);
                }
            }
            // The dragged tile stays in its place, dimmed.
            if scene.dragged.is_some_and(|(dragged, _)| dragged == i) {
                let veil = Color {
                    A: 153,
                    ..themed(BG_PANEL)
                };
                pen.fill_raw(rect, 0.0, veil)?;
            }
        }
        Ok(())
    })
}

fn paint_app_tile(pen: &Pen<'_, '_>, app: &StartEntry, x: f32, y: f32, tile_w: f32) -> Result<()> {
    pen.badge(app, x + (tile_w - 33.6) * 0.5, y + 12.0, 33.6)?;
    paint_tile_name(pen, &app.name, x + tile_w * 0.5, y + 60.8);
    Ok(())
}

fn paint_tile_name(pen: &Pen<'_, '_>, name: &str, cx: f32, cy: f32) {
    let style = pen.style(11.3, false, INK_PRIMARY);
    let (first, second) = split_two_lines(name, |text| pen.width(text, style) <= TILE_TEXT_W);
    pen.centred(first, style, cx, cy, 96.0);
    if let Some(second) = second {
        pen.centred(second, style, cx, cy + 15.2, 96.0);
    }
}

fn paint_folder(
    pen: &Pen<'_, '_>,
    zones: &mut Zones<'_>,
    scene: &StartScene<'_>,
    index: usize,
    width: f32,
    bottom: f32,
) -> Result<()> {
    let Some(StartTile::Folder { name, apps }) = scene.tiles.get(index) else {
        return Ok(());
    };
    let st = &crate::strings::text().start_menu;
    let name_box = [PAD, PILL_TOP, 260.0, PILL_H];
    zones.add(name_box, StartClick::EditName(index));
    pen.fill(name_box, 6.0, BG_SEARCH)?;
    let style = pen.style(14.0, true, INK_PRIMARY);
    let shown = scene.name_edit.map_or(name.as_str(), |edit| &edit.text);
    let mut text_w = pen.width(shown, style).min(242.0);
    if scene.name_edit.is_some_and(|edit| edit.selected) {
        let selection = [33.6, TITLE_CY - 9.6, text_w, 19.2];
        pen.fill_raw(selection, 0.0, pen.ink_exact(BG_SELECTION))?;
        let style = TextStyle {
            color: pen.ink_exact(INK_SELECTION),
            ..style
        };
        pen.text(shown, style, 33.6, TITLE_CY, 242.0);
    } else {
        text_w = pen.text(shown, style, 33.6, TITLE_CY, 242.0);
        if scene.name_edit.is_some() && scene.caret {
            pen.caret(34.0 + text_w, TITLE_CY, 17.0)?;
        }
    }
    let back = paint_pill(
        pen,
        zones,
        st.back,
        width - TITLE_X,
        StartClick::ToggleAllApps,
    )?;
    paint_pill(
        pen,
        zones,
        st.ungroup,
        back - 8.0,
        StartClick::Ungroup(index),
    )?;
    let (tile_w, tile_h) = tile_size(width);
    pen.clipped(GRID_TOP, bottom, width, || {
        for (i, app) in apps.iter().enumerate() {
            let x = PAD + (i % COLUMNS) as f32 * tile_w;
            let y = GRID_TOP + (i / COLUMNS) as f32 * tile_h - scene.scroll;
            let rect = [x, y, tile_w, tile_h];
            let launch = StartClick::LaunchEntry(app.clone());
            if zones.add_cut(rect, GRID_TOP, bottom, launch) {
                pen.fill(rect, 8.0, BG_CARD)?;
            }
            paint_app_tile(pen, app, x, y, tile_w)?;
        }
        Ok(())
    })
}

fn paint_all_apps(
    pen: &Pen<'_, '_>,
    zones: &mut Zones<'_>,
    scene: &StartScene<'_>,
    width: f32,
    bottom: f32,
) -> Result<()> {
    let st = &crate::strings::text().start_menu;
    paint_title(pen, st.all_apps);
    paint_pill(
        pen,
        zones,
        st.back,
        width - TITLE_X,
        StartClick::ToggleAllApps,
    )?;
    let list = app_list(scene.all_apps);
    let heading = pen.style(12.5, true, INK_PRIMARY);
    let style = pen.style(13.0, false, INK_PRIMARY);
    let row_w = width - PAD * 2.0;
    pen.clipped(LIST_CLIP, bottom, width, || {
        let top = LIST_TOP - scene.scroll;
        for (y, letter) in &list.letters {
            let cy = top + y + 23.2;
            if cy > LIST_CLIP - 12.0 && cy < bottom + 12.0 {
                pen.text(letter, heading, 33.6, cy, 60.0);
            }
        }
        for (app, y) in scene.all_apps.iter().zip(&list.rows) {
            let y = top + y;
            if clamp_list_row_zone(y, LIST_ROW_H, LIST_CLIP, bottom).is_none() {
                continue;
            }
            let rect = [PAD, y, row_w, LIST_ROW_H];
            let launch = StartClick::LaunchEntry(app.clone());
            if zones.add_cut(rect, LIST_CLIP, bottom, launch) {
                pen.fill(rect, 8.0, BG_CARD)?;
            }
            pen.badge(app, 33.6, y + 7.2, 24.0)?;
            pen.text(&app.name, style, 69.6, y + LIST_ROW_H * 0.5, row_w - 60.0);
        }
        Ok(())
    })
}

/// The results on the left and, on the right, the chosen one with what it can do.
fn paint_search(
    pen: &Pen<'_, '_>,
    zones: &mut Zones<'_>,
    scene: &StartScene<'_>,
    width: f32,
    bottom: f32,
) -> Result<()> {
    let st = &crate::strings::text().start_menu;
    let card_w = 236.0_f32.min((width - PAD * 2.0) * 0.4);
    let card_x = width - PAD - card_w;
    let left_w = card_x - 14.4 - PAD;
    let flat = scene.search.flat_items();
    let selected = scene.selected_search.min(flat.len().saturating_sub(1));
    let heading = pen.style(14.0, true, INK_PRIMARY);
    let item = pen.style(12.9, false, INK_PRIMARY);
    let sub = pen.style(11.4, false, INK_SECONDARY);
    let mut cursor = 0usize;
    // Where the last thing painted ends.
    let mut y = 80.0;

    if let Some(best) = &scene.search.best {
        pen.text(st.best_match, heading, TITLE_X, y + 8.8, left_w);
        let rect = [PAD, y + 28.0, left_w, 56.0];
        let hovered = zones.add(rect, StartClick::LaunchEntry(best.clone()));
        if hovered || selected == 0 {
            pen.fill(rect, 8.0, BG_CARD)?;
        }
        pen.badge(best, 35.2, y + 40.0, 32.0)?;
        let name = pen.style(14.5, true, INK_PRIMARY);
        pen.text(&best.name, name, 81.6, y + 47.2, left_w - 66.0);
        let kind = best.kind.subtitle();
        pen.text(kind, sub, 81.6, y + 65.6, left_w - 66.0);
        cursor = 1;
        y += 84.0;
    }
    // Always leave room for «search the web and the files».
    let limit = bottom - 116.0;
    for (title, list) in [
        (st.group_apps, &scene.search.apps),
        (st.group_settings, &scene.search.settings),
        (st.group_files, &scene.search.files),
    ] {
        if list.is_empty() {
            continue;
        }
        if y + 77.0 > limit {
            // Not shown, but the keyboard still walks over them.
            cursor += list.len();
            continue;
        }
        pen.text(title, heading, TITLE_X, y + 20.8, left_w);
        y += 40.0;
        for entry in list {
            if y + 36.8 <= limit {
                let rect = [PAD, y, left_w, 36.8];
                let hovered = zones.add(rect, StartClick::SelectSearchIndex(cursor));
                if hovered || selected == cursor {
                    pen.fill(rect, 8.0, BG_CARD)?;
                }
                pen.badge(entry, 35.2, y + 7.2, 22.4)?;
                pen.text(&entry.name, item, 70.4, y + 18.4, left_w - 54.0);
                y += 36.8;
            }
            cursor += 1;
        }
    }

    pen.text(st.search_group, heading, TITLE_X, y + 21.6, left_w);
    y += 41.6;
    let query = scene.query.trim();
    for (label, icon, action) in [
        (
            st.search_web,
            SmallIcon::Globe,
            StartClick::SearchWeb(query.to_owned()),
        ),
        (st.search_files, SmallIcon::Folder, StartClick::SearchFiles),
    ] {
        let rect = [PAD, y, left_w, 32.0];
        if zones.add(rect, action) {
            pen.fill(rect, 8.0, BG_CARD)?;
        }
        draw_small_icon(pen, icon, 43.2, y + 16.0)?;
        let label = label.replace("{q}", query);
        pen.text(&label, item, 65.6, y + 16.0, left_w - 48.0);
        y += 32.0;
    }

    let Some(chosen) = flat.get(selected).copied() else {
        return Ok(());
    };
    let actions = search_actions(scene, chosen);
    let card_h = (170.4 + actions.len() as f32 * menu::MENU_ROW_H).min(bottom - 88.0);
    let centre = card_x + card_w * 0.5;
    pen.fill([card_x, 80.0, card_w, card_h], 10.0, BG_CARD)?;
    pen.badge(chosen, centre - 28.0, 104.0, 56.0)?;
    let name = pen.style(15.0, true, INK_PRIMARY);
    pen.centred(&chosen.name, name, centre, 180.8, card_w - 24.0);
    pen.centred(chosen.kind.subtitle(), sub, centre, 201.6, card_w - 24.0);
    pen.fill([card_x, 223.2, card_w, 1.0 / pen.dpi], 0.0, BORDER_CARD)?;
    let mut y = 232.0;
    for (label, action) in actions {
        let ink = match action {
            Some(action) => {
                let rect = [card_x + 8.0, y, card_w - 16.0, menu::MENU_ROW_H];
                if zones.add(rect, action) {
                    pen.fill(rect, 5.0, BG_HOVER)?;
                }
                INK_PRIMARY
            }
            None => INK_SECONDARY,
        };
        let style = pen.style(12.6, false, ink);
        pen.centred(
            &label,
            style,
            centre,
            y + menu::MENU_ROW_H * 0.5,
            card_w - 24.0,
        );
        y += menu::MENU_ROW_H;
    }
    Ok(())
}

/// What the card of a result offers: open it and, for an app, the same as its menu
/// but the folders.
fn search_actions(
    scene: &StartScene<'_>,
    chosen: &StartEntry,
) -> Vec<(String, Option<StartClick>)> {
    let t = crate::strings::text();
    let open = Some(StartClick::LaunchEntry(chosen.clone()));
    let mut actions = vec![(menu::clean_label(t.open), open)];
    match chosen.kind {
        EntryKind::App => actions.extend(
            app_actions(chosen, scene.start_pins, scene.bar_pins)
                .into_iter()
                .filter(|(_, action)| {
                    !matches!(
                        action,
                        Some(StartClick::NewFolder(_) | StartClick::RemoveFromFolder(_))
                    )
                }),
        ),
        EntryKind::File => actions.push((
            menu::clean_label(t.bar_open_file_location),
            Some(StartClick::OpenLocation(chosen.target.clone())),
        )),
        EntryKind::Setting => {}
    }
    actions
}

fn paint_footer(
    pen: &Pen<'_, '_>,
    zones: &mut Zones<'_>,
    scene: &StartScene<'_>,
    width: f32,
    top: f32,
) -> Result<()> {
    pen.fill([1.0, top, width - 2.0, 1.0 / pen.dpi], 0.0, BORDER_FOOTER)?;
    let cy = top + 30.4;
    let avatar = [30.4, cy - 13.6, 27.2, 27.2];
    pen.fill(avatar, 13.6, BG_CARD)?;
    pen.border(avatar, 13.6, BORDER_PILL)?;
    let initial = scene.username.chars().next().unwrap_or('U');
    let initial: String = initial.to_uppercase().collect();
    pen.centred(&initial, pen.style(12.0, true, INK_PRIMARY), 44.0, cy, 27.0);
    let name = pen.style(13.0, false, INK_PRIMARY);
    pen.text(scene.username, name, 68.8, cy, 240.0);

    for (icon, action, from_right) in [
        (SmallIcon::Folder, StartClick::OpenUserFolder, 122.4),
        (SmallIcon::Sliders, StartClick::OpenWinSettings, 82.4),
        (SmallIcon::Power, StartClick::TogglePowerMenu, 42.4),
    ] {
        let cx = width - from_right;
        let rect = [cx - 16.0, cy - 16.0, 32.0, 32.0];
        if zones.add(rect, action) {
            pen.fill(rect, 7.0, BG_CARD)?;
        }
        draw_small_icon(pen, icon, cx, cy)?;
    }

    if scene.power_open {
        let row = 30.0;
        let (w, h) = (156.0, 12.0 + row * PowerAction::ALL.len() as f32);
        let (x, y) = (width - 22.0 - w, top - h - 6.0);
        pen.fill([x, y, w, h], 10.0, BG_CARD)?;
        let style = pen.style(13.0, false, INK_PRIMARY);
        for (i, action) in PowerAction::ALL.into_iter().enumerate() {
            let rect = [x + 6.0, y + 6.0 + row * i as f32, w - 12.0, row];
            if zones.add(rect, StartClick::Power(action)) {
                pen.fill(rect, 6.0, BG_HOVER)?;
            }
            pen.text(
                action.label(),
                style,
                x + 14.0,
                rect[1] + row * 0.5,
                w - 24.0,
            );
        }
    }
    Ok(())
}

/// The right-click menu: over everything, so a click elsewhere only closes it.
fn paint_menu(
    pen: &Pen<'_, '_>,
    zones: &mut Zones<'_>,
    shown: &StartMenu,
    (width, height): (f32, f32),
) -> Result<()> {
    let entries: Vec<MenuEntry> = shown
        .rows
        .iter()
        .map(|(label, action)| match action {
            Some(_) => MenuEntry::Item(0, label.clone()),
            None => MenuEntry::Disabled(label.clone()),
        })
        .collect();
    let (w, h) = menu::menu_size_dip(&entries, |label, style| {
        let style = TextStyle {
            size: style.size * pen.dpi,
            ..style
        };
        pen.width(label, style)
    });
    let w = w.max(MENU_MIN_W);
    let x = shown.x.min(width - w - 4.0).max(4.0);
    let y = shown.y.min(height - h - 4.0).max(4.0);
    zones.add([0.0, 0.0, width, height], StartClick::CloseMenu);
    zones.add([x, y, w, h], StartClick::Nothing);
    let mut hovered = None;
    for (i, (_, action)) in shown.rows.iter().enumerate() {
        let top = y + menu::MENU_PAD_Y + menu::MENU_ROW_H * i as f32;
        if let Some(action) = action
            && zones.add([x, top, w, menu::MENU_ROW_H], action.clone())
        {
            hovered = Some(i);
        }
    }
    menu::paint_menu_box(
        pen.canvas,
        &entries,
        hovered,
        [
            ((pen.origin.0 + x) * pen.dpi).round(),
            ((pen.origin.1 + y) * pen.dpi).round(),
            w * pen.dpi,
            h * pen.dpi,
        ],
        menu::MENU_RADIUS * pen.dpi,
        w,
        pen.alpha,
        pen.dpi,
    )
}

/// The name in one line if `fits`, or broken between words where the first line is
/// full. The second is cut by the text itself.
fn split_two_lines(name: &str, fits: impl Fn(&str) -> bool) -> (&str, Option<&str>) {
    if fits(name) {
        return (name, None);
    }
    let breaks = || name.match_indices(' ').map(|(at, _)| at);
    let at = breaks()
        .take_while(|&at| fits(&name[..at]))
        .last()
        .or_else(|| breaks().next());
    match at {
        Some(at) => (&name[..at], Some(name[at..].trim_start())),
        None => (name, None),
    }
}

/// Clamps a scrollable list row vertically to `[list_top, list_bottom]` so rows
/// never overlap or intercept clicks on the footer.
pub(super) fn clamp_list_row_zone(
    ry: f32,
    row_h: f32,
    list_top: f32,
    list_bottom: f32,
) -> Option<(f32, f32)> {
    let top = ry.max(list_top);
    let bottom = (ry + row_h).min(list_bottom);
    (bottom > top).then_some((top, bottom))
}

fn paint_entry_badge(
    canvas: &Canvas<'_>,
    entry: &StartEntry,
    x_dip: f32,
    y_dip: f32,
    size_dip: f32,
    dpi: f32,
    alpha: f32,
) -> Result<()> {
    if let Some(icon) = &entry.icon {
        return canvas.image(
            icon,
            x_dip * dpi,
            y_dip * dpi,
            size_dip * dpi,
            size_dip * dpi,
            0.0,
        );
    }
    let bg = match entry.kind {
        EntryKind::App => Color {
            A: (255.0 * alpha).round() as u8,
            R: 46,
            G: 48,
            B: 54,
        },
        EntryKind::Setting => Color {
            A: (255.0 * alpha).round() as u8,
            R: 38,
            G: 62,
            B: 96,
        },
        EntryKind::File => Color {
            A: (255.0 * alpha).round() as u8,
            R: 42,
            G: 42,
            B: 46,
        },
    };
    canvas.fill_rounded(
        x_dip * dpi,
        y_dip * dpi,
        size_dip * dpi,
        size_dip * dpi,
        (size_dip * 0.24) * dpi,
        bg,
    )?;
    let ch = entry
        .name
        .chars()
        .next()
        .unwrap_or('?')
        .to_uppercase()
        .to_string();
    let style = TextStyle {
        size: (size_dip * 0.48) * dpi,
        bold: true,
        mono: false,
        color: Color {
            A: (240.0 * alpha).round() as u8,
            R: 243,
            G: 243,
            B: 245,
        },
    };
    if let Ok((tw, th)) = canvas.measure(&ch, style, size_dip * dpi) {
        let _ = canvas.text(
            &ch,
            style,
            x_dip * dpi + (size_dip * dpi - tw) * 0.5,
            y_dip * dpi + (size_dip * dpi - th) * 0.5,
            size_dip * dpi,
        );
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum SmallIcon {
    Folder,
    Sliders,
    Power,
    Globe,
}

/// A thin outline icon centred at `(cx, cy)`.
fn draw_small_icon(pen: &Pen<'_, '_>, kind: SmallIcon, cx: f32, cy: f32) -> Result<()> {
    let (cx, cy, dpi) = (pen.origin.0 + cx, pen.origin.1 + cy, pen.dpi);
    let color = pen.ink(INK_PRIMARY);
    let color_f = D2D1_COLOR_F {
        r: f32::from(color.R) / 255.0,
        g: f32::from(color.G) / 255.0,
        b: f32::from(color.B) / 255.0,
        a: f32::from(color.A) / 255.0,
    };
    let stroke = (1.1 * dpi).max(1.0);
    let dc = pen.canvas.dc();
    // SAFETY: Direct2D brush lives for the duration of these stroke calls.
    unsafe {
        let brush = dc.CreateSolidColorBrush(&color_f, None)?;
        match kind {
            SmallIcon::Folder => {
                // One outline: the tab on the left goes down to the body.
                let points = [
                    (-7.4, 5.4),
                    (-7.4, -5.0),
                    (-6.6, -5.8),
                    (-2.8, -5.8),
                    (-0.6, -3.8),
                    (6.6, -3.8),
                    (7.4, -3.0),
                    (7.4, 5.4),
                    (6.6, 6.2),
                    (-6.6, 6.2),
                ];
                for (i, from) in points.iter().enumerate() {
                    let to = points[(i + 1) % points.len()];
                    let at = |(x, y): (f32, f32)| Vector2::new((cx + x) * dpi, (cy + y) * dpi);
                    dc.DrawLine(at(*from), at(to), &brush, stroke, None);
                }
            }
            SmallIcon::Sliders => {
                // A knob at one end of each line, on opposite sides.
                for (y, knob, line) in [(-3.6, -3.6, (-1.2, 6.0)), (3.6, 3.6, (-5.2, 1.2))] {
                    let y = (cy + y) * dpi;
                    let ring = D2D1_ELLIPSE {
                        point: Vector2::new((cx + knob) * dpi, y),
                        radiusX: 2.3 * dpi,
                        radiusY: 2.3 * dpi,
                    };
                    dc.DrawEllipse(&ring, &brush, stroke, None);
                    dc.DrawLine(
                        Vector2::new((cx + line.0) * dpi, y),
                        Vector2::new((cx + line.1) * dpi, y),
                        &brush,
                        stroke,
                        None,
                    );
                }
            }
            SmallIcon::Globe => {
                let centre = Vector2::new(cx * dpi, cy * dpi);
                for radius_x in [7.4_f32, 3.2] {
                    let ring = D2D1_ELLIPSE {
                        point: centre,
                        radiusX: radius_x * dpi,
                        radiusY: 7.4 * dpi,
                    };
                    dc.DrawEllipse(&ring, &brush, stroke, None);
                }
                dc.DrawLine(
                    Vector2::new((cx - 7.4) * dpi, centre.Y),
                    Vector2::new((cx + 7.4) * dpi, centre.Y),
                    &brush,
                    stroke,
                    None,
                );
            }
            SmallIcon::Power => {
                // Monochrome outline power symbol (open ring + top vertical stem).
                let rad = 6.6 * dpi;
                let cxf = cx * dpi;
                let cyf = (cy + 1.0) * dpi;
                // Draw segmented ring from -50° to +230° (leaving top gap open).
                let steps = 16usize;
                let start_deg = -50.0_f32.to_radians();
                let end_deg = 230.0_f32.to_radians();
                let mut prev =
                    Vector2::new(cxf + rad * start_deg.cos(), cyf + rad * start_deg.sin());
                for i in 1..=steps {
                    let t = i as f32 / steps as f32;
                    let ang = start_deg + (end_deg - start_deg) * t;
                    let next = Vector2::new(cxf + rad * ang.cos(), cyf + rad * ang.sin());
                    dc.DrawLine(prev, next, &brush, stroke, None);
                    prev = next;
                }
                // Top vertical stem
                dc.DrawLine(
                    Vector2::new(cxf, cyf - rad - 1.5 * dpi),
                    Vector2::new(cxf, cyf - 0.4 * dpi),
                    &brush,
                    stroke,
                    None,
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_breaks_between_words_only_when_it_does_not_fit() {
        let fits = |text: &str| text.chars().count() <= 12;
        assert_eq!(split_two_lines("Ajustes", fits), ("Ajustes", None));
        assert_eq!(
            split_two_lines("Google Chrome", fits),
            ("Google", Some("Chrome"))
        );
        assert_eq!(
            split_two_lines("AMD Radeon Software Beta", fits),
            ("AMD Radeon", Some("Software Beta"))
        );
        // A first word too long still gives its line, and one word alone is cut.
        assert_eq!(
            split_two_lines("Administrador de tareas", fits),
            ("Administrador", Some("de tareas"))
        );
        assert_eq!(
            split_two_lines("Desfragmentador", fits),
            ("Desfragmentador", None)
        );
    }

    #[test]
    fn the_list_goes_under_its_letters() {
        let app = |name: &str| StartEntry::new(name.into(), String::new(), EntryKind::App);
        let list = app_list(&[app("7-Zip"), app("Ábaco"), app("Ajedrez"), app("Bloc")]);
        let letters: Vec<&str> = list.letters.iter().map(|(_, l)| l.as_str()).collect();
        assert_eq!(letters, ["#", "A", "B"]);
        let row = |headers: f32, rows: f32| headers * LIST_HEADER_H + rows * LIST_ROW_H;
        let expected = [row(1.0, 0.0), row(2.0, 1.0), row(2.0, 2.0), row(3.0, 3.0)];
        for (got, want) in list.rows.iter().zip(expected) {
            assert!((got - want).abs() < 1e-3, "{got} {want}");
        }
        assert!((list.height - row(3.0, 4.0)).abs() < 1e-3);
    }

    #[test]
    fn only_what_does_not_fit_scrolls() {
        let tile = StartTile::App(StartEntry::new("a".into(), "a".into(), EntryKind::App));
        let max = |count: usize| {
            let tiles = vec![tile.clone(); count];
            max_scroll(StartView::Pinned, &tiles, &[], 720.0)
        };
        assert_eq!(max(0), 0.0);
        assert_eq!(max(30), 0.0);
        assert!((max(31) - (GRID_TOP + 6.0 * TILE_H - (720.0 - FOOTER_H))).abs() < 1e-3);
        assert_eq!(max_scroll(StartView::Folder(3), &[], &[], 720.0), 0.0);
    }

    #[test]
    fn the_drop_is_where_the_tile_is_painted() {
        let (w, h) = tile_size(660.0);
        let middle = (PAD + w * 1.5, GRID_TOP + h * 0.5);
        assert_eq!(drop_at(middle, 660.0, 0.0, 9), start_pins::Drop::Into(1));
        assert_eq!(drop_at(middle, 660.0, h, 9), start_pins::Drop::Into(7));
    }
}
