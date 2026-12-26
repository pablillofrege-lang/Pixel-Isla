//! DirectComposition + Direct2D rendering for the taskbar (bottom, left or right).
//!
//! Used both by the live bar windows and by the off-screen preview renderer (T8),
//! guaranteeing pixel-identical output without opening desktop windows.

use std::{collections::HashMap, sync::Arc};

use anyhow::Result;
use pixel_config::{BarBackground, BarPosition, BarStyle};
use pixel_core::bar::{
    BASE_LIMIT_RING, BASE_PRESSED_BOX_R, BASE_TRAY_ICON, BASE_TRAY_ICON_PITCH, BarLayout,
    LimitsDetail, PillBulge,
};
use pixel_core::task_progress::TaskProgress;
use pixel_shell::{
    icons::IconImage,
    status::{Network, Volume},
    tray::TrayIcon,
};
use windows::{
    Graphics::{IGeometrySource2D, IGeometrySource2D_Impl},
    UI::{
        Color,
        Composition::{
            CompositionBitmapInterpolationMode, CompositionBorderMode, CompositionBrush,
            CompositionDrawingSurface, CompositionGeometricClip, CompositionPath,
            CompositionPathGeometry, CompositionRoundedRectangleGeometry, CompositionStretch,
            CompositionSurfaceBrush, ContainerVisual, SpriteVisual,
        },
    },
    Win32::{
        Graphics::Direct2D::{
            Common::{
                D2D_RECT_F, D2D_SIZE_F, D2D1_BEZIER_SEGMENT, D2D1_COLOR_F,
                D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED,
            },
            D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_SMALL, D2D1_ELLIPSE,
            D2D1_ROUNDED_RECT, D2D1_SWEEP_DIRECTION_CLOCKWISE,
            D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE, ID2D1DeviceContext, ID2D1Factory,
            ID2D1Geometry, ID2D1PathGeometry,
        },
        System::WinRT::Graphics::Direct2D::{
            IGeometrySource2DInterop, IGeometrySource2DInterop_Impl,
        },
    },
    core::Interface,
};
use windows_numerics::{Matrix3x2, Vector2, Vector3};

use crate::{
    bar::{
        extras::ExtraFace,
        weather::Condition,
        widget_card::{
            BarLimitsData, BarWeatherData, level_color, paint_limit_ring, paint_weather_icon,
        },
    },
    gfx::{Canvas, Gfx, TextStyle, glyph, network_glyph},
};

fn ink_primary() -> Color {
    crate::gfx::ui_text()
}
fn ink_secondary() -> Color {
    crate::gfx::ui_secondary()
}
fn ink_separator() -> Color {
    crate::gfx::ui_text_alpha(42)
}
fn ink_selected_box() -> Color {
    crate::gfx::ui_tile_bg()
}
fn ink_indicator_idle() -> Color {
    crate::gfx::ui_secondary()
}
fn ink_indicator_active() -> Color {
    crate::gfx::ui_text()
}
const INK_ERROR: Color = Color {
    A: 255,
    R: 255,
    G: 69,
    B: 58,
};
/// An app asking for attention, or whose task is paused.
const INK_ATTENTION: Color = Color {
    A: 255,
    R: 255,
    G: 160,
    B: 10,
};

#[derive(Clone, Debug)]
pub struct BarRenderApp {
    pub id: String,
    pub label: String,
    pub icon: Option<Arc<IconImage>>,
    pub running: bool,
    pub active: bool,
    pub attention: bool,
    pub progress: Option<TaskProgress>,
}

#[derive(Clone, Debug)]
pub struct BarRenderWeb {
    pub name: String,
    pub url: String,
    pub icon: Option<Arc<IconImage>>,
}

#[derive(Clone, Debug)]
pub struct BarRenderMedia {
    pub cover: Option<Arc<IconImage>>,
    pub playing: bool,
}

#[derive(Clone, Debug)]
pub struct BarRenderState {
    /// Where the mouse is along the bar, in DIP.
    pub pointer: Option<f32>,
    pub style: BarStyle,
    pub background: BarBackground,
    pub apps: Vec<BarRenderApp>,
    pub webs: Vec<BarRenderWeb>,
    pub media: Option<BarRenderMedia>,
    pub limits: BarLimitsData,
    pub weather: Option<BarWeatherData>,
    /// Extra widgets by layout slot (`pixel_core::bar::MAX_EXTRAS` entries).
    pub extras: Vec<Option<ExtraFace>>,
    pub network: Network,
    pub volume: Volume,
    pub tray_icons: Vec<TrayIcon>,
    pub input_language: Option<String>,
    pub battery_percent: Option<u8>,
    pub time_text: String,
    pub date_text: String,
    /// App index showing the `#282829` box (pressed icon or preview hovered).
    pub selected_app: Option<usize>,
}

struct CachedIconBrush {
    has_real_icon: bool,
    brush: CompositionSurfaceBrush,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct BulgeClipKey {
    pill: (u32, u32, u32, u32),
    bulge: (u32, u32, u32),
    style: BarStyle,
    position: BarPosition,
}

struct CachedBackdrop {
    visual: SpriteVisual,
    clip_geo: CompositionRoundedRectangleGeometry,
    rect_clip: CompositionGeometricClip,
    path_geo: CompositionPathGeometry,
    path_clip: CompositionGeometricClip,
    using_path_clip: bool,
    last_path_key: Option<BulgeClipKey>,
    attached: bool,
}

struct CachedCover {
    art: Arc<IconImage>,
    size_px: u32,
    visual: SpriteVisual,
    attached: bool,
}

struct CachedRegion<K> {
    width: u32,
    height: u32,
    key: K,
    /// Theme and letter it was painted with.
    look: crate::gfx::Look,
    surface: CompositionDrawingSurface,
    visual: SpriteVisual,
    attached: bool,
}

#[derive(PartialEq)]
struct PillKey {
    w_px: u32,
    h_px: u32,
    position: BarPosition,
    pill: (u32, u32, u32, u32),
    bulge: Option<(u32, u32, u32)>,
    style: BarStyle,
    background: BarBackground,
    surface: pixel_config::SurfaceTheme,
    metal: u32,
    /// Twinkle of the Christmas lights and what they notice of the pointer.
    lights: (u32, Option<u32>),
    use_host_backdrop: bool,
    scale_bits: u32,
    dpi_bits: u32,
    start_x: u32,
    start_w: u32,
    selected_app: Option<usize>,
    indicators: Vec<(u32, u32, bool, bool, Option<TaskProgress>)>,
    overflow: Option<(u32, u32)>,
    separators: Vec<u32>,
}

#[derive(PartialEq, Eq)]
struct MusicKey {
    playing: bool,
    has_cover: bool,
    scale_bits: u32,
    dpi_bits: u32,
}

#[derive(PartialEq, Eq)]
struct LimitsKey {
    column: bool,
    items: Vec<(u8, Option<u8>, Option<String>)>,
    detail: LimitsDetail,
    transparent: bool,
    scale_bits: u32,
    dpi_bits: u32,
}

#[derive(PartialEq, Eq)]
struct WeatherKey {
    column: bool,
    temp: Option<i16>,
    fahrenheit: bool,
    condition: Option<Condition>,
    is_day: bool,
    scale_bits: u32,
    dpi_bits: u32,
}

#[derive(PartialEq)]
struct ExtrasKey {
    faces: Vec<Option<ExtraFace>>,
    /// Left edge and width of every present slot, so a move or resize repaints.
    spans: Vec<(u32, u32)>,
    transparent: bool,
    scale_bits: u32,
    dpi_bits: u32,
}

#[derive(PartialEq, Eq)]
struct StatusKey {
    column: bool,
    network: Network,
    volume: Volume,
    tray_ids: Vec<String>,
    show_chevron: bool,
    input_language: Option<String>,
    show_quick: bool,
    battery_percent: Option<u8>,
    scale_bits: u32,
    dpi_bits: u32,
}

#[derive(PartialEq, Eq)]
struct ClockKey {
    column: bool,
    time_text: String,
    date_text: String,
    transparent: bool,
    scale_bits: u32,
    dpi_bits: u32,
}

#[derive(PartialEq, Eq)]
struct BellKey {
    scale_bits: u32,
    dpi_bits: u32,
}

/// Visual tree for a single bar window with independently cached layers so
/// clock, music, status and widget updates repaint only their own small surface.
pub struct BarScene {
    root: ContainerVisual,
    backdrop_layer: ContainerVisual,
    chrome_layer: ContainerVisual,
    widgets_layer: ContainerVisual,
    cover_layer: ContainerVisual,
    icons_layer: ContainerVisual,
    backdrop: Option<CachedBackdrop>,
    pill_region: Option<CachedRegion<PillKey>>,
    music_region: Option<CachedRegion<MusicKey>>,
    limits_region: Option<CachedRegion<LimitsKey>>,
    weather_region: Option<CachedRegion<WeatherKey>>,
    extras_region: Option<CachedRegion<ExtrasKey>>,
    status_region: Option<CachedRegion<StatusKey>>,
    clock_region: Option<CachedRegion<ClockKey>>,
    bell_region: Option<CachedRegion<BellKey>>,
    cover: Option<CachedCover>,
    icon_brushes: HashMap<String, CachedIconBrush>,
    icon_visuals: Vec<(String, SpriteVisual)>,
}

impl BarScene {
    pub fn new(gfx: &Gfx) -> Result<Self> {
        let root = gfx.compositor.CreateContainerVisual()?;
        let backdrop_layer = gfx.compositor.CreateContainerVisual()?;
        let chrome_layer = gfx.compositor.CreateContainerVisual()?;
        let widgets_layer = gfx.compositor.CreateContainerVisual()?;
        let cover_layer = gfx.compositor.CreateContainerVisual()?;
        let icons_layer = gfx.compositor.CreateContainerVisual()?;
        let children = root.Children()?;
        children.InsertAtTop(&backdrop_layer)?;
        children.InsertAtTop(&chrome_layer)?;
        children.InsertAtTop(&widgets_layer)?;
        children.InsertAtTop(&cover_layer)?;
        children.InsertAtTop(&icons_layer)?;
        Ok(Self {
            root,
            backdrop_layer,
            chrome_layer,
            widgets_layer,
            cover_layer,
            icons_layer,
            backdrop: None,
            pill_region: None,
            music_region: None,
            limits_region: None,
            weather_region: None,
            extras_region: None,
            status_region: None,
            clock_region: None,
            bell_region: None,
            cover: None,
            icon_brushes: HashMap::new(),
            icon_visuals: Vec::new(),
        })
    }

    pub fn root(&self) -> &ContainerVisual {
        &self.root
    }

    /// Updates the visual layers for `layout` and `state` at physical `dpi_scale`
    /// while reusing the backdrop brush, chrome surface and icon bitmaps.
    pub fn render(
        &mut self,
        gfx: &Gfx,
        layout: &BarLayout,
        state: &BarRenderState,
        dpi_scale: f32,
        use_host_backdrop: bool,
    ) -> Result<()> {
        let w_px = (layout.window_width * dpi_scale).ceil().max(1.0) as u32;
        let h_px = (layout.window_height * dpi_scale).ceil().max(1.0) as u32;
        let size = Vector2::new(w_px as f32, h_px as f32);
        self.root.SetSize(size)?;
        self.backdrop_layer.SetSize(size)?;
        self.chrome_layer.SetSize(size)?;
        self.widgets_layer.SetSize(size)?;
        self.cover_layer.SetSize(size)?;
        self.icons_layer.SetSize(size)?;

        let column = layout.is_column();
        let position = layout.position;
        // The window-frame pill, and the thickness of the bar (its short side).
        let pill_x = (layout.pill.x * dpi_scale).round();
        let pill_y = (layout.pill.y * dpi_scale).round();
        let pill_w = (layout.pill.width * dpi_scale).round().max(1.0);
        let pill_h = (layout.pill.height * dpi_scale).round().max(1.0);
        let thickness = if column { pill_w } else { pill_h };
        let radius_px = match state.style {
            BarStyle::Floating => thickness * 0.5,
            BarStyle::Notch => (layout.metrics.radius * dpi_scale).min(thickness * 0.5),
        };

        // 1. Cached live glass backdrop behind the pill. When bulged, uses a single
        //    CompositionPathGeometry built from the exact same Direct2D path as
        //    `paint_bulged_pill` so the glass never pokes out above the pill curve.
        let want_backdrop = use_host_backdrop && state.background == BarBackground::Glass;
        if want_backdrop {
            // A notch keeps its rounded corners beyond the screen edge, so the clip
            // reaches `radius_px` past the pill on that side.
            let reach = match state.style {
                BarStyle::Notch => radius_px,
                BarStyle::Floating => 0.0,
            };
            let (clip_w, clip_h) = if column {
                (pill_w + reach, pill_h)
            } else {
                (pill_w, pill_h + reach)
            };
            let clip_offset = if position == BarPosition::Left {
                Vector2::new(-reach, 0.0)
            } else {
                Vector2::new(0.0, 0.0)
            };
            if self.backdrop.is_none() {
                let brush: CompositionBrush = gfx.compositor.CreateHostBackdropBrush()?.cast()?;
                let visual = gfx.compositor.CreateSpriteVisual()?;
                visual.SetBrush(&brush)?;
                let _ = visual.SetBorderMode(CompositionBorderMode::Soft);
                let clip_geo = gfx.compositor.CreateRoundedRectangleGeometry()?;
                let rect_clip = gfx.compositor.CreateGeometricClipWithGeometry(&clip_geo)?;
                visual.SetClip(&rect_clip)?;
                let path_geo = gfx.compositor.CreatePathGeometry()?;
                let path_clip = gfx.compositor.CreateGeometricClipWithGeometry(&path_geo)?;

                self.backdrop = Some(CachedBackdrop {
                    visual,
                    clip_geo,
                    rect_clip,
                    path_geo,
                    path_clip,
                    using_path_clip: false,
                    last_path_key: None,
                    attached: false,
                });
            }
            if let Some(bd) = &mut self.backdrop {
                if let Some(bulge) = layout.bulge
                    && bulge.height > 0.25
                {
                    let flat = layout.horizontal();
                    let fx = flat.pill.x * dpi_scale;
                    let fy = flat.pill.y * dpi_scale;
                    let fw = (flat.pill.width * dpi_scale).max(1.0);
                    let fh = (flat.pill.height * dpi_scale).max(1.0);
                    let fr = match state.style {
                        BarStyle::Floating => fh * 0.5,
                        BarStyle::Notch => (flat.metrics.radius * dpi_scale).min(fh * 0.5),
                    };
                    let across_px = (flat.window_height * dpi_scale).ceil();
                    let q = |v: f32| (v * 10.0).round() as u32;
                    let path_key = BulgeClipKey {
                        pill: (q(fx), q(fy), q(fw), q(fh)),
                        bulge: (
                            q(bulge.center_x * dpi_scale),
                            q(bulge.height * dpi_scale),
                            q(bulge.half_width * dpi_scale),
                        ),
                        style: state.style,
                        position,
                    };
                    if bd.last_path_key != Some(path_key)
                        && let Ok(factory) = gfx.d2d_factory()
                    {
                        let geom = BulgedPillGeom {
                            x: fx,
                            y: fy,
                            w: fw,
                            h: fh,
                            r: fr,
                            bulge_cx: bulge.center_x * dpi_scale,
                            bulge_h: bulge.height * dpi_scale,
                            bulge_hw: bulge.half_width * dpi_scale,
                            style: state.style,
                            position,
                            across_px,
                        };
                        let source: IGeometrySource2D = BulgedPillSource { factory, geom }.into();
                        if let Ok(path) = CompositionPath::Create(&source) {
                            let _ = bd.path_geo.SetPath(&path);
                            bd.last_path_key = Some(path_key);
                        }
                    }
                    bd.visual.SetOffset(Vector3::new(0.0, 0.0, 0.0))?;
                    bd.visual.SetSize(size)?;
                    if !bd.using_path_clip {
                        bd.visual.SetClip(&bd.path_clip)?;
                        bd.using_path_clip = true;
                    }
                } else {
                    bd.visual.SetOffset(Vector3::new(pill_x, pill_y, 0.0))?;
                    bd.visual.SetSize(Vector2::new(pill_w, pill_h))?;
                    bd.clip_geo.SetSize(Vector2::new(clip_w, clip_h))?;
                    bd.clip_geo.SetOffset(clip_offset)?;
                    bd.clip_geo
                        .SetCornerRadius(Vector2::new(radius_px, radius_px))?;
                    if bd.using_path_clip {
                        bd.visual.SetClip(&bd.rect_clip)?;
                        bd.using_path_clip = false;
                    }
                }
                if !bd.attached {
                    self.backdrop_layer.Children()?.InsertAtTop(&bd.visual)?;
                    bd.attached = true;
                }
            }
        } else if let Some(bd) = &mut self.backdrop
            && bd.attached
        {
            self.backdrop_layer.Children()?.Remove(&bd.visual)?;
            bd.attached = false;
        }

        // 2. Independently cached Direct2D layers: pill chrome, music, limits, weather,
        //    status, clock and bell each repaint only when their own state changes.
        let scale_bits = layout.metrics.scale.to_bits();
        let dpi_bits = dpi_scale.to_bits();
        let transparent = state.background == BarBackground::Transparent;

        // 2a. Pill background, bulge, Start grid, selected box, app indicators & separators.
        // The chrome is pure geometry: a column paints the horizontal layout it was
        // turned from, through a rotation of the canvas (see `with_column_turn`).
        let pill_key = build_pill_key(w_px, h_px, layout, state, dpi_scale, use_host_backdrop);
        let flat = layout.horizontal();
        let across_px = (flat.window_height * dpi_scale).ceil();
        sync_cached_region(
            &mut self.pill_region,
            &self.chrome_layer,
            gfx,
            Some((0.0, 0.0, w_px, h_px, pill_key)),
            |canvas| {
                with_column_turn(canvas.dc(), position, across_px, || {
                    paint_pill_chrome(canvas, flat, state, dpi_scale, use_host_backdrop)
                })
            },
        )?;

        if let Some(right) = layout.right {
            // Length of a zone along the bar (a zone that is absent has none).
            let along_len = |r: pixel_core::layout::Rect| if column { r.height } else { r.width };
            // 2b. Music controls (play/pause + placeholder when no cover bitmap).
            let music_spec = state.media.as_ref().zip(right.music_rect).map(|(m, rect)| {
                let x = (rect.x * dpi_scale).round();
                let y = (rect.y * dpi_scale).round();
                let w = (rect.width * dpi_scale).ceil().max(1.0) as u32;
                let h = (rect.height * dpi_scale).ceil().max(1.0) as u32;
                let key = MusicKey {
                    playing: m.playing,
                    has_cover: m.cover.is_some(),
                    scale_bits,
                    dpi_bits,
                };
                (x, y, w, h, key)
            });
            sync_cached_region(
                &mut self.music_region,
                &self.widgets_layer,
                gfx,
                music_spec,
                |canvas| paint_music_region(canvas, layout, right, state, dpi_scale),
            )?;

            // 2c. AI limits widget (rings + optional percentage & reset time).
            let limits_spec = right.limits_rect.map(|rect| {
                let x = (rect.x * dpi_scale).round();
                let y = (rect.y * dpi_scale).round();
                let w = (rect.width * dpi_scale).ceil().max(1.0) as u32;
                let h = (rect.height * dpi_scale).ceil().max(1.0) as u32;
                let items = state
                    .limits
                    .bar_items
                    .iter()
                    .take(3)
                    .map(|it| (it.provider as u8, it.percent_5h, it.reset_5h_short.clone()))
                    .collect();
                let key = LimitsKey {
                    column,
                    items,
                    detail: right.limits_detail,
                    transparent,
                    scale_bits,
                    dpi_bits,
                };
                (x, y, w, h, key)
            });
            sync_cached_region(
                &mut self.limits_region,
                &self.widgets_layer,
                gfx,
                limits_spec,
                |canvas| paint_limits_region(canvas, layout, right, state, dpi_scale),
            )?;

            // 2d. Weather widget (icon + temperature or "—").
            let weather_spec = right.weather_rect.map(|rect| {
                let x = (rect.x * dpi_scale).round();
                let y = (rect.y * dpi_scale).round();
                let w = (rect.width * dpi_scale).ceil().max(1.0) as u32;
                let h = (rect.height * dpi_scale).ceil().max(1.0) as u32;
                let (temp, fahrenheit, condition, is_day) =
                    state
                        .weather
                        .as_ref()
                        .map_or((None, false, None, true), |wx| {
                            let (t, c, d) = wx.forecast.as_ref().map_or((None, None, true), |f| {
                                (Some(f.temperature), f.condition, f.is_day)
                            });
                            (t, wx.fahrenheit, c, d)
                        });
                let key = WeatherKey {
                    column,
                    temp,
                    fahrenheit,
                    condition,
                    is_day,
                    scale_bits,
                    dpi_bits,
                };
                (x, y, w, h, key)
            });
            sync_cached_region(
                &mut self.weather_region,
                &self.widgets_layer,
                gfx,
                weather_spec,
                |canvas| paint_weather_region(canvas, layout, right, state, dpi_scale),
            )?;

            // 2d'. Extra widgets (timer, song, GitHub, batteries, GIF, mic, storage, bin).
            let extras_spec = extras_span(&right).map(|(left, width)| {
                let x = (left * dpi_scale).round();
                let y = (right.tray_chevron.y * dpi_scale).round();
                let w = (width * dpi_scale).ceil().max(1.0) as u32;
                let h = (right.tray_chevron.height * dpi_scale).ceil().max(1.0) as u32;
                let q = |v: f32| (v * 10.0).round() as u32;
                let key = ExtrasKey {
                    faces: state.extras.clone(),
                    spans: right
                        .extras
                        .iter()
                        .flatten()
                        .map(|r| (q(r.x), q(r.width)))
                        .collect(),
                    transparent,
                    scale_bits,
                    dpi_bits,
                };
                (x, y, w, h, key)
            });
            sync_cached_region(
                &mut self.extras_region,
                &self.widgets_layer,
                gfx,
                extras_spec,
                |canvas| {
                    let origin = extras_span(&right).map_or(0.0, |(left, _)| left);
                    crate::bar::extras_paint::paint_extras(
                        canvas,
                        right,
                        &state.extras,
                        layout.metrics.scale,
                        dpi_scale,
                        origin,
                    )
                },
            )?;

            // 2e. Status region (visible tray icons + chevron + input language + network + volume).
            let (status_left, status_right) = if column {
                (
                    right.tray_icons.map_or(right.tray_chevron.y, |r| r.y),
                    right.quick_settings.y + right.quick_settings.height,
                )
            } else {
                (
                    right.tray_icons.map_or(right.tray_chevron.x, |r| r.x),
                    right.quick_settings.x + right.quick_settings.width,
                )
            };
            let status_span = (status_right - status_left).max(0.0);
            let status_spec = (status_span > 0.5).then(|| {
                // The zone's place and size in the window: a row along the bottom
                // bar, a column down the side one.
                let (status_x, status_y, status_w, status_h) = if column {
                    (
                        (right.tray_chevron.x * dpi_scale).round(),
                        (status_left * dpi_scale).round(),
                        (right.tray_chevron.width * dpi_scale).ceil().max(1.0) as u32,
                        (status_span * dpi_scale).ceil().max(1.0) as u32,
                    )
                } else {
                    (
                        (status_left * dpi_scale).round(),
                        (right.tray_chevron.y * dpi_scale).round(),
                        (status_span * dpi_scale).ceil().max(1.0) as u32,
                        (right.tray_chevron.height * dpi_scale).ceil().max(1.0) as u32,
                    )
                };
                let status_key = StatusKey {
                    column,
                    network: state.network,
                    volume: state.volume,
                    tray_ids: state.tray_icons.iter().map(|t| t.id.clone()).collect(),
                    show_chevron: along_len(right.tray_chevron) > 0.0,
                    input_language: state.input_language.clone(),
                    show_quick: along_len(right.quick_settings) > 0.0,
                    battery_percent: state.battery_percent,
                    scale_bits,
                    dpi_bits,
                };
                (status_x, status_y, status_w, status_h, status_key)
            });
            sync_cached_region(
                &mut self.status_region,
                &self.widgets_layer,
                gfx,
                status_spec,
                |canvas| paint_status_region(canvas, layout, right, state, dpi_scale),
            )?;

            // 2f. Clock region (HH:mm + dd/MM/yyyy; repaints only when minute/date changes).
            let clk_spec = (along_len(right.clock) > 0.5).then(|| {
                let clk_x = (right.clock.x * dpi_scale).round();
                let clk_y = (right.clock.y * dpi_scale).round();
                let clk_w = (right.clock.width * dpi_scale).ceil().max(1.0) as u32;
                let clk_h = (right.clock.height * dpi_scale).ceil().max(1.0) as u32;
                let clk_key = ClockKey {
                    column,
                    time_text: state.time_text.clone(),
                    date_text: state.date_text.clone(),
                    transparent,
                    scale_bits,
                    dpi_bits,
                };
                (clk_x, clk_y, clk_w, clk_h, clk_key)
            });
            sync_cached_region(
                &mut self.clock_region,
                &self.widgets_layer,
                gfx,
                clk_spec,
                |canvas| paint_clock_region(canvas, layout, right, state, dpi_scale),
            )?;

            // 2g. Notification bell region.
            let bell_spec = (along_len(right.bell) > 0.5).then(|| {
                let bell_x = (right.bell.x * dpi_scale).round();
                let bell_y = (right.bell.y * dpi_scale).round();
                let bell_w = (right.bell.width * dpi_scale).ceil().max(1.0) as u32;
                let bell_h = (right.bell.height * dpi_scale).ceil().max(1.0) as u32;
                let bell_key = BellKey {
                    scale_bits,
                    dpi_bits,
                };
                (bell_x, bell_y, bell_w, bell_h, bell_key)
            });
            sync_cached_region(
                &mut self.bell_region,
                &self.widgets_layer,
                gfx,
                bell_spec,
                |canvas| paint_bell_region(canvas, layout, right, dpi_scale),
            )?;
        } else {
            sync_cached_region::<MusicKey, _>(
                &mut self.music_region,
                &self.widgets_layer,
                gfx,
                None,
                |_| Ok(()),
            )?;
            sync_cached_region::<LimitsKey, _>(
                &mut self.limits_region,
                &self.widgets_layer,
                gfx,
                None,
                |_| Ok(()),
            )?;
            sync_cached_region::<WeatherKey, _>(
                &mut self.weather_region,
                &self.widgets_layer,
                gfx,
                None,
                |_| Ok(()),
            )?;
            sync_cached_region::<ExtrasKey, _>(
                &mut self.extras_region,
                &self.widgets_layer,
                gfx,
                None,
                |_| Ok(()),
            )?;
            sync_cached_region::<StatusKey, _>(
                &mut self.status_region,
                &self.widgets_layer,
                gfx,
                None,
                |_| Ok(()),
            )?;
            sync_cached_region::<ClockKey, _>(
                &mut self.clock_region,
                &self.widgets_layer,
                gfx,
                None,
                |_| Ok(()),
            )?;
            sync_cached_region::<BellKey, _>(
                &mut self.bell_region,
                &self.widgets_layer,
                gfx,
                None,
                |_| Ok(()),
            )?;
        }

        // 3. Cached album-art sprite (avoids re-uploading/clipping artwork on every hover frame).
        self.sync_cover_sprite(gfx, layout, state, dpi_scale)?;

        // 4. Cached app + web icon sprites positioned via compositor transforms (zero bitmap churn).
        self.sync_icon_sprites(gfx, layout, state, dpi_scale)?;

        Ok(())
    }

    fn sync_cover_sprite(
        &mut self,
        gfx: &Gfx,
        layout: &BarLayout,
        state: &BarRenderState,
        dpi: f32,
    ) -> Result<()> {
        let cover_info = layout
            .right
            .and_then(|r| r.music_cover)
            .zip(state.media.as_ref().and_then(|m| m.cover.as_ref()));
        let Some((rect, art)) = cover_info else {
            if let Some(c) = &mut self.cover
                && c.attached
            {
                let _ = self.cover_layer.Children()?.Remove(&c.visual);
                c.attached = false;
            }
            return Ok(());
        };

        let cx = rect.x * dpi;
        let cy = rect.y * dpi;
        let cw = rect.width * dpi;
        let ch = rect.height * dpi;
        let size_px = cw.ceil().max(1.0) as u32;

        let need_rebuild = self
            .cover
            .as_ref()
            .is_none_or(|c| !Arc::ptr_eq(&c.art, art) || c.size_px != size_px);
        if need_rebuild {
            let s = size_px as f32;
            let cr = (s * 0.22).max(3.0);
            let brush = gfx.canvas(size_px, size_px, |canvas| {
                canvas.image(art, 0.0, 0.0, s, s, cr)
            })?;
            brush.SetStretch(CompositionStretch::Fill)?;
            brush.SetBitmapInterpolationMode(CompositionBitmapInterpolationMode::Linear)?;
            if let Some(c) = &mut self.cover {
                c.art = Arc::clone(art);
                c.size_px = size_px;
                c.visual.SetBrush(&brush)?;
            } else {
                let visual = gfx.compositor.CreateSpriteVisual()?;
                visual.SetBrush(&brush)?;
                self.cover = Some(CachedCover {
                    art: Arc::clone(art),
                    size_px,
                    visual,
                    attached: false,
                });
            }
        }
        if let Some(c) = &mut self.cover {
            c.visual.SetOffset(Vector3::new(cx, cy, 0.0))?;
            c.visual.SetSize(Vector2::new(cw, ch))?;
            if !c.attached {
                self.cover_layer.Children()?.InsertAtTop(&c.visual)?;
                c.attached = true;
            }
        }
        Ok(())
    }

    fn sync_icon_sprites(
        &mut self,
        gfx: &Gfx,
        layout: &BarLayout,
        state: &BarRenderState,
        dpi: f32,
    ) -> Result<()> {
        let app_count = layout.apps.len().min(state.apps.len());
        let web_count = layout.webs.len().min(state.webs.len());
        let total = app_count + web_count;
        let icons_children = self.icons_layer.Children()?;

        // Trim extra visuals if the icon count shrank.
        while self.icon_visuals.len() > total {
            if let Some((_, visual)) = self.icon_visuals.pop() {
                let _ = icons_children.Remove(&visual);
            }
        }

        for idx in 0..total {
            let (slot, cache_id, label, icon_opt) = if idx < app_count {
                let app = &state.apps[idx];
                (
                    &layout.apps[idx],
                    app.id.clone(),
                    app.label.as_str(),
                    app.icon.as_ref(),
                )
            } else {
                let web = &state.webs[idx - app_count];
                (
                    &layout.webs[idx - app_count],
                    format!("web:{}:{}", web.url, web.name),
                    web.name.as_str(),
                    web.icon.as_ref(),
                )
            };

            let needs_brush = match self.icon_brushes.get(&cache_id) {
                Some(cached) => !cached.has_real_icon && icon_opt.is_some(),
                None => true,
            };
            if needs_brush {
                let brush = build_icon_brush(gfx, label, icon_opt)?;
                self.icon_brushes.insert(
                    cache_id.clone(),
                    CachedIconBrush {
                        has_real_icon: icon_opt.is_some(),
                        brush,
                    },
                );
            }

            let brush = &self.icon_brushes[&cache_id].brush;
            if idx < self.icon_visuals.len() {
                if self.icon_visuals[idx].0 != cache_id || needs_brush {
                    self.icon_visuals[idx].0.clone_from(&cache_id);
                    self.icon_visuals[idx].1.SetBrush(brush)?;
                }
            } else {
                let visual = gfx.compositor.CreateSpriteVisual()?;
                visual.SetBrush(brush)?;
                icons_children.InsertAtTop(&visual)?;
                self.icon_visuals.push((cache_id, visual));
            }

            let visual = &self.icon_visuals[idx].1;
            visual.SetOffset(Vector3::new(slot.icon.x * dpi, slot.icon.y * dpi, 0.0))?;
            visual.SetSize(Vector2::new(slot.icon.width * dpi, slot.icon.height * dpi))?;
        }

        // Evict brushes for apps/webs no longer present so cache stays bounded.
        if self.icon_brushes.len() > 80 {
            let active_ids: std::collections::HashSet<String> = state
                .apps
                .iter()
                .map(|a| a.id.clone())
                .chain(
                    state
                        .webs
                        .iter()
                        .map(|w| format!("web:{}:{}", w.url, w.name)),
                )
                .collect();
            self.icon_brushes.retain(|id, _| active_ids.contains(id));
        }

        Ok(())
    }
}

/// The «…» button.
const BASE_DOTS_STEP: f32 = 7.0;
const BASE_DOT_R: f32 = 1.9;

#[derive(Clone, Copy)]
pub(super) struct MarkSizes {
    pub short_w: f32,
    pub active_w: f32,
    pub height: f32,
}

/// What shows under the icon of an app that is open, `x` and `width` being its icon's.
pub(super) fn paint_app_mark(
    canvas: &Canvas,
    app: &BarRenderApp,
    x: f32,
    center_y: f32,
    width: f32,
    sizes: MarkSizes,
) -> Result<()> {
    if !app.running {
        return Ok(());
    }
    if let Some(progress) = app.progress {
        return paint_progress(canvas, progress, x, center_y, width, sizes.height);
    }
    let mark_w = if app.active {
        sizes.active_w
    } else {
        sizes.short_w
    };
    let color = if app.attention {
        INK_ATTENTION
    } else if app.active {
        ink_indicator_active()
    } else {
        ink_indicator_idle()
    };
    canvas.fill_rounded(
        x + (width - mark_w) * 0.5,
        center_y - sizes.height * 0.5,
        mark_w,
        sizes.height,
        sizes.height * 0.5,
        color,
    )
}

/// The task of an app, in the place of its mark: a track as wide as the icon and
/// what is done, or three dots when the app cannot tell.
fn paint_progress(
    canvas: &Canvas,
    progress: TaskProgress,
    x: f32,
    center_y: f32,
    width: f32,
    height: f32,
) -> Result<()> {
    let (percent, color) = match progress {
        TaskProgress::Indeterminate => {
            let step = width * 0.3;
            let middle = x + width * 0.5;
            for dot in [middle - step, middle, middle + step] {
                paint_circle(canvas, dot, center_y, height * 0.5, ink_indicator_active())?;
            }
            return Ok(());
        }
        TaskProgress::Normal(percent) => (percent, ink_indicator_active()),
        TaskProgress::Paused(percent) => (percent, INK_ATTENTION),
        TaskProgress::Error(percent) => (percent, INK_ERROR),
    };
    let (top, radius) = (center_y - height * 0.5, height * 0.5);
    let track = crate::gfx::ui_text_alpha(60);
    canvas.fill_rounded(x, top, width, height, radius, track)?;
    // Never thinner than a dot: a task that has just started is seen too.
    let done = (width * f32::from(percent) / 100.0).max(height);
    canvas.fill_rounded(x, top, done, height, radius, color)
}

fn build_icon_brush(
    gfx: &Gfx,
    label: &str,
    icon: Option<&Arc<IconImage>>,
) -> Result<CompositionSurfaceBrush> {
    const ICON_SURFACE_PX: u32 = 64;
    let size = ICON_SURFACE_PX as f32;
    let brush = gfx.canvas(ICON_SURFACE_PX, ICON_SURFACE_PX, |canvas| {
        if let Some(icon) = icon {
            // Real icons are drawn unclipped (avoids edge artifacts when scaled).
            canvas.image(icon, 0.0, 0.0, size, size, 0.0)
        } else {
            let icon_r = (size * 0.22).max(3.0);
            paint_fallback_app(canvas, 0.0, 0.0, size, size, icon_r, label)
        }
    })?;
    brush.SetStretch(CompositionStretch::Fill)?;
    brush.SetBitmapInterpolationMode(CompositionBitmapInterpolationMode::Linear)?;
    Ok(brush)
}

fn sync_cached_region<K: PartialEq, F>(
    slot: &mut Option<CachedRegion<K>>,
    layer: &ContainerVisual,
    gfx: &Gfx,
    spec: Option<(f32, f32, u32, u32, K)>,
    paint: F,
) -> Result<()>
where
    F: FnOnce(&Canvas<'_>) -> Result<()>,
{
    let Some((x, y, w_px, h_px, key)) = spec else {
        if let Some(cached) = slot.as_mut()
            && cached.attached
        {
            let _ = layer.Children()?.Remove(&cached.visual);
            cached.attached = false;
        }
        return Ok(());
    };
    let look = crate::gfx::ui_look();
    let size = Vector2::new(w_px as f32, h_px as f32);
    let need_new = slot
        .as_ref()
        .is_none_or(|c| c.width != w_px || c.height != h_px);
    if need_new {
        if let Some(old) = slot.take()
            && old.attached
        {
            let _ = layer.Children()?.Remove(&old.visual);
        }
        let (surface, brush) = gfx.create_drawing_surface(w_px, h_px)?;
        gfx.redraw_canvas(&surface, paint)?;
        let visual = gfx.compositor.CreateSpriteVisual()?;
        visual.SetBrush(&brush)?;
        visual.SetSize(size)?;
        visual.SetOffset(Vector3::new(x, y, 0.0))?;
        layer.Children()?.InsertAtTop(&visual)?;
        *slot = Some(CachedRegion {
            width: w_px,
            height: h_px,
            key,
            look,
            surface,
            visual,
            attached: true,
        });
        return Ok(());
    }
    if let Some(cached) = slot.as_mut() {
        cached.visual.SetOffset(Vector3::new(x, y, 0.0))?;
        cached.visual.SetSize(size)?;
        if !cached.attached {
            layer.Children()?.InsertAtTop(&cached.visual)?;
            cached.attached = true;
        }
        if cached.key != key || cached.look != look {
            gfx.redraw_canvas(&cached.surface, paint)?;
            cached.key = key;
            cached.look = look;
        }
    }
    Ok(())
}

fn build_pill_key(
    w_px: u32,
    h_px: u32,
    layout: &BarLayout,
    state: &BarRenderState,
    dpi: f32,
    use_host_backdrop: bool,
) -> PillKey {
    let q = |v: f32| (v * 10.0).round() as u32;
    let position = layout.position;
    let layout = layout.horizontal();
    let indicators = layout
        .apps
        .iter()
        .zip(state.apps.iter())
        .filter(|(_, app)| app.running)
        .map(|(slot, app)| {
            (
                q(slot.icon.x),
                q(slot.icon.width),
                app.active,
                app.attention,
                app.progress,
            )
        })
        .collect();
    let mut separators = Vec::new();
    if let Some(r) = layout.right {
        separators.push(q(r.separator_x));
        if let Some(sx) = r.limits_separator_x {
            separators.push(q(sx));
        }
        if let Some(sx) = r.weather_separator_x {
            separators.push(q(sx));
        }
        if let Some(sx) = r.extras_separator_x {
            separators.push(q(sx));
        }
        separators.push(q(r.end_separator_x));
    }
    PillKey {
        w_px,
        h_px,
        position,
        pill: (
            q(layout.pill.x),
            q(layout.pill.y),
            q(layout.pill.width),
            q(layout.pill.height),
        ),
        bulge: layout
            .bulge
            .map(|b| (q(b.center_x), q(b.height), q(b.half_width))),
        style: state.style,
        background: state.background,
        surface: crate::gfx::ui_surface(),
        metal: crate::gfx::metal_frame(),
        lights: (
            crate::gfx::twinkle(),
            state
                .pointer
                .filter(|_| crate::gfx::is_christmas())
                .map(|x| (x / 6.0).max(0.0) as u32),
        ),
        use_host_backdrop,
        scale_bits: layout.metrics.scale.to_bits(),
        dpi_bits: dpi.to_bits(),
        start_x: q(layout.start.icon.x),
        start_w: q(layout.start.icon.width),
        selected_app: state.selected_app,
        indicators,
        overflow: layout
            .overflow
            .map(|slot| (q(slot.icon.x), q(slot.icon.width))),
        separators,
    }
}

/// Runs `paint` with the canvas turned so that what is drawn for a bottom bar (x along
/// the bar, y across it with the screen edge at the largest y) lands where a column at
/// the left or right edge has it. A point `(x, y)` goes to `(y, x)` on the right edge
/// and to `(across_px - y, x)` on the left one; a bottom bar is left as it is.
fn with_column_turn(
    dc: &ID2D1DeviceContext,
    position: BarPosition,
    across_px: f32,
    paint: impl FnOnce() -> Result<()>,
) -> Result<()> {
    if position == BarPosition::Bottom {
        return paint();
    }
    // SAFETY: Reads and sets the transform of the context being painted; restored below.
    let base = unsafe {
        let mut base = Matrix3x2::default();
        dc.GetTransform(&mut base);
        base
    };
    let (flip, shift) = if position == BarPosition::Left {
        (-1.0, across_px)
    } else {
        (1.0, 0.0)
    };
    let turned = Matrix3x2 {
        M11: 0.0,
        M12: 1.0,
        M21: flip,
        M22: 0.0,
        M31: base.M31 + shift,
        M32: base.M32,
    };
    // SAFETY: Same context as above.
    unsafe { dc.SetTransform(&turned) };
    let painted = paint();
    // SAFETY: Same context as above.
    unsafe { dc.SetTransform(&base) };
    painted
}

fn color_f(color: Color) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: f32::from(color.R) / 255.0,
        g: f32::from(color.G) / 255.0,
        b: f32::from(color.B) / 255.0,
        a: f32::from(color.A) / 255.0,
    }
}

fn paint_pill_chrome(
    canvas: &Canvas<'_>,
    layout: &BarLayout,
    state: &BarRenderState,
    dpi: f32,
    use_host_backdrop: bool,
) -> Result<()> {
    let px = |dip: f32| dip * dpi;
    let pill = layout.pill;
    let pill_x = px(pill.x);
    let pill_y = px(pill.y);
    let pill_w = px(pill.width);
    let pill_h = px(pill.height);
    let radius = match state.style {
        BarStyle::Floating => pill_h * 0.5,
        BarStyle::Notch => px(layout.metrics.radius).min(pill_h * 0.5),
    };

    // Pill background fill & border.
    let surface = crate::gfx::ui_surface();
    let theme_pal = pixel_core::island::theme::surface_palette(surface);
    let (fill, border, highlight, hl_on_border) = match state.background {
        BarBackground::Glass => {
            let alpha = if surface != pixel_config::SurfaceTheme::Black {
                theme_pal
                    .alpha
                    .min(if use_host_backdrop { 205 } else { 225 })
            } else if use_host_backdrop {
                188
            } else {
                196
            };
            (
                Color {
                    A: alpha,
                    R: theme_pal.body[0],
                    G: theme_pal.body[1],
                    B: theme_pal.body[2],
                },
                Color {
                    A: theme_pal.border[3].max(30),
                    R: theme_pal.border[0],
                    G: theme_pal.border[1],
                    B: theme_pal.border[2],
                },
                Some(Color {
                    A: 12,
                    R: 255,
                    G: 255,
                    B: 255,
                }),
                false,
            )
        }
        BarBackground::Transparent => (
            Color {
                A: 88,
                R: 12,
                G: 13,
                B: 16,
            },
            Color {
                A: 42,
                R: 255,
                G: 255,
                B: 255,
            },
            None,
            false,
        ),
        BarBackground::Black => (
            Color {
                A: theme_pal.alpha,
                R: theme_pal.body[0],
                G: theme_pal.body[1],
                B: theme_pal.body[2],
            },
            Color {
                A: theme_pal.border[3],
                R: theme_pal.border[0],
                G: theme_pal.border[1],
                B: theme_pal.border[2],
            },
            Some(Color {
                A: 18,
                R: 255,
                G: 255,
                B: 255,
            }),
            true,
        ),
    };

    let chroma = theme_pal.is_chroma && state.background != BarBackground::Transparent;
    let (fill, border, highlight) = if chroma {
        // The metal is opaque and has its own bevel instead of a border.
        (Color { A: 255, ..fill }, Color::default(), None)
    } else {
        (fill, border, highlight)
    };
    paint_pill_shape(
        canvas,
        layout,
        pill_x,
        pill_y,
        pill_w,
        pill_h,
        radius,
        layout.bulge,
        state.style,
        fill,
        border,
        highlight,
        hl_on_border,
        layout.metrics.scale,
        dpi,
    )?;
    if chroma {
        // A notch goes on past the edge of the screen: no bevel on that side.
        let depth = match state.style {
            BarStyle::Floating => pill_h,
            BarStyle::Notch => pill_h * 2.0,
        };
        // Only what the pill takes: the window is as wide as the screen.
        let lift = |x: f32| layout.bulge_lift_at(x / dpi) * dpi;
        let (left, right) = ((pill_x - 2.0).max(0.0).floor(), pill_x + pill_w + 2.0);
        let highest = (left as u32..right as u32)
            .map(|x| lift(x as f32))
            .fold(0.0, f32::max);
        let top = (pill_y - highest - 2.0).max(0.0).floor();
        let right = right.min(px(layout.window_width)).ceil();
        let bottom = (pill_y + pill_h + 2.0).min(px(layout.window_height)).ceil();
        let size = (
            (right - left).max(1.0) as u32,
            (bottom - top).max(1.0) as u32,
        );
        let shape = [pill_x - left, pill_y - top, pill_w, depth];
        let picture =
            crate::gfx::metal_picture(size, shape, radius, dpi, false, |x| lift(x + left));
        canvas.image_atop(&picture, left, top)?;
    }
    if crate::gfx::is_christmas() {
        // The bulge of a menu takes the top edge: the ornaments wait below it.
        let from = pill_x + radius * 0.9;
        let width = pill_w - radius * 1.8;
        if layout.bulge.is_none() && width > 0.0 {
            canvas.snow_line(
                (pill_x, pill_y),
                pill_w,
                radius,
                px(4.0),
                dpi,
                pill_w as u32,
            )?;
            canvas.garland((from, pill_y + px(1.5)), width, dpi, state.pointer)?;
            canvas.holly(from - px(6.0), pill_y + px(2.0), px(20.0))?;
        }
    }

    // Start button (4-square rounded grid, vertically centered; no hover fill).
    let start_size = px(layout.start.icon.width);
    paint_start_grid(
        canvas,
        px(layout.start.icon.x),
        pill_y + (pill_h - start_size) * 0.5,
        start_size,
    )?;

    // `#282829` box behind a pressed app icon or an app whose preview is hovered.
    if let Some(sel_idx) = state.selected_app
        && let Some(box_rect) = layout.pressed_box_for_app(sel_idx)
    {
        canvas.fill_rounded(
            px(box_rect.x),
            px(box_rect.y),
            px(box_rect.width),
            px(box_rect.height),
            px(BASE_PRESSED_BOX_R * layout.metrics.scale),
            ink_selected_box(),
        )?;
    }

    // Running/active indicators under app icons (webs intentionally have no indicator dot).
    let ind_y = pill_y + pill_h - px(5.3 * layout.metrics.scale);
    let ind_h = px(layout.metrics.indicator_h).max(2.0);
    for (idx, slot) in layout.apps.iter().enumerate() {
        let Some(app) = state.apps.get(idx) else {
            break;
        };
        let sizes = MarkSizes {
            short_w: px(layout.metrics.indicator_short_w),
            active_w: px(layout.metrics.indicator_active_w),
            height: ind_h,
        };
        paint_app_mark(
            canvas,
            app,
            px(slot.icon.x),
            ind_y,
            px(slot.icon.width),
            sizes,
        )?;
    }

    // The «…» button of the apps that do not fit.
    if let Some(slot) = layout.overflow {
        let middle = px(slot.icon.x + slot.icon.width * 0.5);
        let y = px(slot.icon.y + slot.icon.height * 0.5);
        let grown = slot.magnification * layout.metrics.scale;
        for dot in [-1.0, 0.0, 1.0] {
            let x = middle + px(BASE_DOTS_STEP * grown) * dot;
            paint_circle(canvas, x, y, px(BASE_DOT_R * grown), ink_indicator_active())?;
        }
    }

    // Separators in the right-hand zone.
    if let Some(right) = layout.right {
        let sep_h = px(right.separator_h);
        let sep_y = pill_y + (pill_h - sep_h) * 0.5;
        let sep_color = if state.background == BarBackground::Transparent {
            Color {
                A: 102,
                R: 255,
                G: 255,
                B: 255,
            }
        } else {
            ink_separator()
        };
        let draw_sep = |sx_dip: f32| -> Result<()> {
            canvas.fill_rounded(
                px(sx_dip) - 0.5 * dpi,
                sep_y,
                1.0 * dpi,
                sep_h,
                0.5 * dpi,
                sep_color,
            )
        };
        draw_sep(right.separator_x)?;
        if let Some(sx) = right.limits_separator_x {
            draw_sep(sx)?;
        }
        if let Some(sx) = right.weather_separator_x {
            draw_sep(sx)?;
        }
        if let Some(sx) = right.extras_separator_x {
            draw_sep(sx)?;
        }
        draw_sep(right.end_separator_x)?;
    }

    Ok(())
}

fn paint_music_region(
    canvas: &Canvas<'_>,
    layout: &BarLayout,
    right: pixel_core::bar::RightZone,
    state: &BarRenderState,
    dpi: f32,
) -> Result<()> {
    let (Some(media), Some(origin), Some(cover_rect), Some(toggle_rect)) = (
        &state.media,
        right.music_rect,
        right.music_cover,
        right.music_toggle,
    ) else {
        return Ok(());
    };
    let px = |dip: f32| dip * dpi;
    let ox = origin.x;
    let oy = origin.y;

    if media.cover.is_none() {
        let cx = px(cover_rect.x - ox);
        let cy = px(cover_rect.y - oy);
        let cw = px(cover_rect.width);
        let ch = px(cover_rect.height);
        let cr = (cw * 0.22).max(3.0);
        canvas.fill_rounded(
            cx,
            cy,
            cw,
            ch,
            cr,
            Color {
                A: 255,
                R: 44,
                G: 48,
                B: 62,
            },
        )?;
        canvas.glyph(
            '\u{E8D6}',
            cw * 0.55,
            ink_primary(),
            cx + cw * 0.5,
            cy + ch * 0.5,
        )?;
    }

    let toggle_cx = px((toggle_rect.x - ox) + toggle_rect.width * 0.5);
    let toggle_cy = px((toggle_rect.y - oy) + toggle_rect.height * 0.5);
    if media.playing {
        let bar_w = px(3.7 * layout.metrics.scale);
        let bar_h = px(10.7 * layout.metrics.scale);
        let bar_gap = px(1.3 * layout.metrics.scale);
        let bar_r = px(1.0 * layout.metrics.scale);
        let total_w = bar_w * 2.0 + bar_gap;
        let left_x = toggle_cx - total_w * 0.5;
        let top_y = toggle_cy - bar_h * 0.5;
        canvas.fill_rounded(left_x, top_y, bar_w, bar_h, bar_r, ink_primary())?;
        canvas.fill_rounded(
            left_x + bar_w + bar_gap,
            top_y,
            bar_w,
            bar_h,
            bar_r,
            ink_primary(),
        )?;
    } else {
        paint_play_triangle(
            canvas.dc(),
            toggle_cx,
            toggle_cy,
            px(9.5 * layout.metrics.scale),
            px(11.0 * layout.metrics.scale),
            ink_primary(),
        )?;
    }
    Ok(())
}

fn paint_limits_region(
    canvas: &Canvas<'_>,
    layout: &BarLayout,
    right: pixel_core::bar::RightZone,
    state: &BarRenderState,
    dpi: f32,
) -> Result<()> {
    let Some(rect) = right.limits_rect else {
        return Ok(());
    };
    if right.limits_detail == LimitsDetail::Hidden || state.limits.bar_items.is_empty() {
        return Ok(());
    }
    let scale = layout.metrics.scale;
    let px = |dip: f32| dip * dpi;
    let transparent = state.background == BarBackground::Transparent;
    let ring_d = BASE_LIMIT_RING * scale;
    let stroke_w = (3.4 * scale * dpi).max(2.0);
    let pad_x = 6.0 * scale;
    let gap = match right.limits_detail {
        LimitsDetail::RingsOnly => 8.0 * scale,
        _ => 12.0 * scale,
    };
    let item_w = match right.limits_detail {
        LimitsDetail::Full => pixel_core::bar::BASE_LIMIT_ITEM_FULL_W * scale,
        LimitsDetail::PercentOnly => pixel_core::bar::BASE_LIMIT_ITEM_PERCENT_W * scale,
        LimitsDetail::RingsOnly => ring_d,
        LimitsDetail::Hidden => return Ok(()),
    };
    let column = layout.is_column();
    let cy = px(rect.height * 0.5);
    let sub_color = if transparent {
        Color {
            A: 230,
            R: 255,
            G: 255,
            B: 255,
        }
    } else {
        Color {
            A: 255,
            R: 156,
            G: 156,
            B: 160,
        }
    };

    for (idx, item) in state.limits.bar_items.iter().take(3).enumerate() {
        let ix = pad_x + (idx as f32) * (item_w + gap);
        // In a column the rings go down the bar, centred across it.
        let (ring_cx, ring_cy) = if column {
            (px(rect.width * 0.5), px(ix + ring_d * 0.5))
        } else {
            (px(ix + ring_d * 0.5), cy)
        };
        paint_limit_ring(
            canvas,
            item.provider,
            item.percent_5h,
            ring_cx,
            ring_cy,
            px(ring_d),
            stroke_w,
            transparent,
        )?;

        if column || right.limits_detail == LimitsDetail::RingsOnly {
            continue;
        }
        let text_x = px(ix + ring_d + 6.0 * scale);
        let max_w = px((item_w - ring_d - 6.0 * scale).max(16.0));
        let pct_text = match item.percent_5h {
            Some(p) => format!("{p}%"),
            None => "—".to_owned(),
        };
        let pct_style = TextStyle {
            size: px(12.5 * scale),
            bold: true,
            mono: false,
            color: level_color(item.percent_5h),
        };
        let (_, ph) = canvas.measure(&pct_text, pct_style, max_w)?;

        if right.limits_detail == LimitsDetail::Full {
            let reset_str = item.reset_5h_short.as_deref().unwrap_or("—");
            let reset_style = TextStyle {
                size: px(10.0 * scale),
                bold: false,
                mono: false,
                color: sub_color,
            };
            let (_, rh) = canvas.measure(reset_str, reset_style, max_w)?;
            let vgap = px(-scale);
            let total_h = ph + vgap + rh;
            let top_y = cy - total_h * 0.5;
            canvas.text(&pct_text, pct_style, text_x, top_y, max_w)?;
            canvas.text(reset_str, reset_style, text_x, top_y + ph + vgap, max_w)?;
        } else {
            canvas.text(&pct_text, pct_style, text_x, cy - ph * 0.5, max_w)?;
        }
    }
    Ok(())
}

/// Left edge and width (DIPs) of the block that holds every extra widget.
fn extras_span(right: &pixel_core::bar::RightZone) -> Option<(f32, f32)> {
    let mut present = right.extras.iter().flatten();
    let first = present.next()?;
    let last = present.last().unwrap_or(first);
    Some((first.x, last.x + last.width - first.x))
}

fn paint_weather_region(
    canvas: &Canvas<'_>,
    layout: &BarLayout,
    right: pixel_core::bar::RightZone,
    state: &BarRenderState,
    dpi: f32,
) -> Result<()> {
    let Some(rect) = right.weather_rect else {
        return Ok(());
    };
    let scale = layout.metrics.scale;
    let px = |dip: f32| dip * dpi;
    let icon_sz = 23.0 * scale;
    let column = layout.is_column();
    let mut icon_x = 6.0 * scale;
    let mut icon_y = (rect.height - icon_sz) * 0.5;

    let (condition, is_day, temp_text, temp_color) = if let Some((wx, f)) = state
        .weather
        .as_ref()
        .and_then(|w| w.forecast.as_ref().map(|f| (w, f)))
    {
        (
            f.condition,
            f.is_day,
            crate::bar::widget_card::format_bar_temp(f.temperature, wx.fahrenheit),
            ink_primary(),
        )
    } else {
        (None, true, "—".to_owned(), ink_secondary())
    };

    let temp_style = TextStyle {
        size: px(13.5 * scale),
        bold: true,
        mono: false,
        color: temp_color,
    };
    if column {
        // The icon sits over the temperature, both centred across the bar.
        let max_w = px(rect.width);
        let (tw, th) = canvas.measure(&temp_text, temp_style, max_w)?;
        let gap = px(1.0 * scale);
        let top = (px(rect.height) - (px(icon_sz) + gap + th)) * 0.5;
        icon_x = (rect.width - icon_sz) * 0.5;
        icon_y = top / dpi;
        paint_weather_icon(
            canvas,
            condition,
            is_day,
            px(icon_x),
            px(icon_y),
            px(icon_sz),
        )?;
        canvas.text(
            &temp_text,
            temp_style,
            (px(rect.width) - tw) * 0.5,
            top + px(icon_sz) + gap,
            max_w,
        )?;
        return Ok(());
    }

    paint_weather_icon(
        canvas,
        condition,
        is_day,
        px(icon_x),
        px(icon_y),
        px(icon_sz),
    )?;
    let text_x = px(icon_x + icon_sz + 5.0 * scale);
    let max_w = px((rect.width - (icon_x + icon_sz + 8.0 * scale)).max(16.0));
    let (_, th) = canvas.measure(&temp_text, temp_style, max_w)?;
    canvas.text(
        &temp_text,
        temp_style,
        text_x,
        px(rect.height * 0.5) - th * 0.5,
        max_w,
    )?;
    Ok(())
}

/// The status zone of a column: tray icons and the chevron down the bar, the input
/// language under them and the network and volume glyphs side by side.
fn paint_status_region_column(
    canvas: &Canvas<'_>,
    layout: &BarLayout,
    right: pixel_core::bar::RightZone,
    state: &BarRenderState,
    dpi: f32,
) -> Result<()> {
    let scale = layout.metrics.scale;
    let px = |dip: f32| dip * dpi;
    let oy = right.tray_icons.map_or(right.tray_chevron.y, |r| r.y);
    let cx = px(right.tray_chevron.width * 0.5);

    if let Some(tray_rect) = right.tray_icons {
        let icon_s = px(BASE_TRAY_ICON * scale);
        let pitch = BASE_TRAY_ICON_PITCH * scale;
        for (i, item) in state.tray_icons.iter().enumerate() {
            let slot_y = (tray_rect.y - oy) + i as f32 * pitch;
            let iy = px(slot_y + (pitch - BASE_TRAY_ICON * scale) * 0.5);
            let ix = cx - icon_s * 0.5;
            if let Some(img) = &item.icon {
                let _ = canvas.image(img, ix, iy, icon_s, icon_s, px(2.5 * scale));
            } else {
                let _ = canvas.fill_rounded(
                    ix,
                    iy,
                    icon_s,
                    icon_s,
                    px(3.0 * scale),
                    ink_selected_box(),
                );
            }
        }
    }

    if right.tray_chevron.width > 0.5 && right.tray_chevron.height > 0.5 {
        canvas.glyph(
            glyph::HIDDEN_ICONS,
            px(11.0 * scale),
            ink_secondary(),
            cx,
            px((right.tray_chevron.y - oy) + right.tray_chevron.height * 0.5),
        )?;
    }

    if let Some(lang_rect) = right.input_language
        && let Some(code) = &state.input_language
    {
        let style = TextStyle {
            size: px(11.5 * scale),
            bold: true,
            mono: false,
            color: ink_primary(),
        };
        let max_w = px(lang_rect.width);
        if let Ok((tw, th)) = canvas.measure(code, style, max_w) {
            let _ = canvas.text(
                code,
                style,
                cx - tw * 0.5,
                px((lang_rect.y - oy) + lang_rect.height * 0.5) - th * 0.5,
                max_w,
            );
        }
    }

    let quick = right.quick_settings;
    if quick.width > 0.5 && quick.height > 0.5 {
        let net_char = match state.network {
            Network::Offline => glyph::OFFLINE,
            Network::Ethernet => glyph::ETHERNET,
            Network::Wifi { bars, .. } => network_glyph::WIFI[usize::from(bars.clamp(1, 4) - 1)],
        };
        let vol_char = if state.volume.muted {
            glyph::MUTE
        } else {
            glyph::VOLUME[usize::from(state.volume.level.min(3))]
        };
        let qs_y = quick.y - oy;
        // With the battery percentage shown the glyphs move up to make room for it.
        let glyph_cy = if state.battery_percent.is_some() {
            px(qs_y + quick.height * 0.36)
        } else {
            px(qs_y + quick.height * 0.5)
        };
        canvas.glyph(
            net_char,
            px(13.5 * scale),
            ink_primary(),
            px(quick.width * 0.30),
            glyph_cy,
        )?;
        canvas.glyph(
            vol_char,
            px(13.5 * 1.25 * scale),
            ink_primary(),
            px(quick.width * 0.68),
            glyph_cy,
        )?;
        if let Some(pct) = state.battery_percent {
            let style = TextStyle {
                size: px(9.5 * scale),
                bold: true,
                mono: false,
                color: ink_secondary(),
            };
            let txt = format!("{pct}%");
            let max_w = px(quick.width);
            if let Ok((tw, th)) = canvas.measure(&txt, style, max_w) {
                let _ = canvas.text(
                    &txt,
                    style,
                    cx - tw * 0.5,
                    px(qs_y + quick.height * 0.74) - th * 0.5,
                    max_w,
                );
            }
        }
    }
    Ok(())
}

fn paint_status_region(
    canvas: &Canvas<'_>,
    layout: &BarLayout,
    right: pixel_core::bar::RightZone,
    state: &BarRenderState,
    dpi: f32,
) -> Result<()> {
    if layout.is_column() {
        return paint_status_region_column(canvas, layout, right, state, dpi);
    }
    let scale = layout.metrics.scale;
    let px = |dip: f32| dip * dpi;
    let ox = right.tray_icons.map_or(right.tray_chevron.x, |r| r.x);
    let status_y = px(right.tray_chevron.height * 0.5);

    if let Some(tray_rect) = right.tray_icons {
        let icon_s = px(BASE_TRAY_ICON * scale);
        let pitch = BASE_TRAY_ICON_PITCH * scale;
        for (i, item) in state.tray_icons.iter().enumerate() {
            let slot_x = (tray_rect.x - ox) + i as f32 * pitch;
            let ix = px(slot_x + (pitch - BASE_TRAY_ICON * scale) * 0.5);
            let iy = status_y - icon_s * 0.5;
            if let Some(img) = &item.icon {
                let _ = canvas.image(img, ix, iy, icon_s, icon_s, px(2.5 * scale));
            } else {
                let _ = canvas.fill_rounded(
                    ix,
                    iy,
                    icon_s,
                    icon_s,
                    px(3.0 * scale),
                    ink_selected_box(),
                );
            }
        }
    }

    if right.tray_chevron.width > 0.5 {
        let chev_x = right.tray_chevron.x - ox;
        canvas.glyph(
            glyph::HIDDEN_ICONS,
            px(11.0 * scale),
            ink_secondary(),
            px(chev_x + right.tray_chevron.width * 0.5),
            status_y,
        )?;
    }

    if let Some(lang_rect) = right.input_language
        && let Some(code) = &state.input_language
    {
        let lang_x = lang_rect.x - ox;
        let style = TextStyle {
            size: px(11.5 * scale),
            bold: true,
            mono: false,
            color: ink_primary(),
        };
        if let Ok((tw, th)) = canvas.measure(code, style, px(lang_rect.width)) {
            let _ = canvas.text(
                code,
                style,
                px(lang_x) + (px(lang_rect.width) - tw) * 0.5,
                status_y - th * 0.5,
                px(lang_rect.width),
            );
        }
    }

    if right.quick_settings.width > 0.5 {
        let net_size = px(13.5 * scale);
        let vol_size = px(13.5 * 1.25 * scale);
        let net_char = match state.network {
            Network::Offline => glyph::OFFLINE,
            Network::Ethernet => glyph::ETHERNET,
            Network::Wifi { bars, .. } => {
                let idx = usize::from(bars.clamp(1, 4) - 1);
                network_glyph::WIFI[idx]
            }
        };
        let vol_char = if state.volume.muted {
            glyph::MUTE
        } else {
            let idx = usize::from(state.volume.level.min(3));
            glyph::VOLUME[idx]
        };
        let qs_x = right.quick_settings.x - ox;
        canvas.glyph(
            net_char,
            net_size,
            ink_primary(),
            px(qs_x + right.quick_settings.width * 0.30),
            status_y,
        )?;
        canvas.glyph(
            vol_char,
            vol_size,
            ink_primary(),
            px(qs_x + right.quick_settings.width * 0.68),
            status_y,
        )?;
        if let Some(pct) = state.battery_percent {
            let txt = format!("{pct}%");
            let style = TextStyle {
                size: px(9.5 * scale),
                bold: true,
                mono: false,
                color: ink_secondary(),
            };
            let _ = canvas.text(
                &txt,
                style,
                px(qs_x + right.quick_settings.width - 20.0 * scale),
                status_y + px(4.0 * scale),
                px(24.0 * scale),
            );
        }
    }
    Ok(())
}

fn paint_clock_region(
    canvas: &Canvas<'_>,
    layout: &BarLayout,
    right: pixel_core::bar::RightZone,
    state: &BarRenderState,
    dpi: f32,
) -> Result<()> {
    let px = |dip: f32| dip * dpi;
    let date_color = if state.background == BarBackground::Transparent {
        Color {
            A: 230,
            R: 255,
            G: 255,
            B: 255,
        }
    } else {
        ink_secondary()
    };
    let time_style = TextStyle {
        size: px(layout.metrics.time_font),
        bold: true,
        mono: false,
        color: ink_primary(),
    };
    let date_style = TextStyle {
        size: px(layout.metrics.date_font),
        bold: false,
        mono: false,
        color: date_color,
    };
    let clock_max_w = px(right.clock.width - 4.0);
    let (tw, th) = canvas.measure(&state.time_text, time_style, clock_max_w)?;
    let (dw, dh) = canvas.measure(&state.date_text, date_style, clock_max_w)?;
    let gap = px(-2.0 * layout.metrics.scale);
    let total_h = th + gap + dh;
    let top_y = (px(right.clock.height) - total_h) * 0.5;
    let clock_cx = px(right.clock.width * 0.5);
    canvas.text(
        &state.time_text,
        time_style,
        clock_cx - tw * 0.5,
        top_y,
        clock_max_w,
    )?;
    canvas.text(
        &state.date_text,
        date_style,
        clock_cx - dw * 0.5,
        top_y + th + gap,
        clock_max_w,
    )?;
    Ok(())
}

fn paint_bell_region(
    canvas: &Canvas<'_>,
    layout: &BarLayout,
    right: pixel_core::bar::RightZone,
    dpi: f32,
) -> Result<()> {
    let px = |dip: f32| dip * dpi;
    canvas.glyph(
        glyph::NOTIFICATIONS,
        px(13.5 * layout.metrics.scale),
        ink_primary(),
        px(right.bell.width * 0.5),
        px(right.bell.height * 0.5),
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn paint_pill_shape(
    canvas: &Canvas<'_>,
    layout: &BarLayout,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    bulge: Option<PillBulge>,
    style: BarStyle,
    fill: Color,
    border: Color,
    highlight: Option<Color>,
    hl_on_border: bool,
    scale: f32,
    dpi: f32,
) -> Result<()> {
    let dc = canvas.dc();
    let border_f = color_f(border);
    let stroke = (1.0 * dpi).max(1.0);
    let hl_offset = if hl_on_border {
        stroke * 0.5
    } else {
        stroke * 1.2
    };

    if let Some(b) = bulge
        && b.height > 0.25
    {
        return paint_bulged_pill(
            dc, layout, x, y, w, h, r, b, style, fill, border, highlight, hl_offset, scale, dpi,
            stroke,
        );
    }

    match style {
        BarStyle::Floating => {
            canvas.fill_rounded(x, y, w, h, r, fill)?;
            let rect = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: x + stroke * 0.5,
                    top: y + stroke * 0.5,
                    right: x + w - stroke * 0.5,
                    bottom: y + h - stroke * 0.5,
                },
                radiusX: (r - stroke * 0.5).max(0.0),
                radiusY: (r - stroke * 0.5).max(0.0),
            };
            // SAFETY: Direct2D brush lives for the duration of the draw call.
            unsafe {
                let brush = dc.CreateSolidColorBrush(&border_f, None)?;
                dc.DrawRoundedRectangle(&rect, &brush, stroke, None);
                if let Some(hl) = highlight {
                    let hl_f = color_f(hl);
                    let hl_brush = dc.CreateSolidColorBrush(&hl_f, None)?;
                    dc.DrawLine(
                        Vector2::new(x + r, y + hl_offset),
                        Vector2::new(x + w - r, y + hl_offset),
                        &hl_brush,
                        stroke,
                        None,
                    );
                }
            }
        }
        BarStyle::Notch => {
            // Single fill pass with clip so translucent glass has no double-painted
            // band at the bottom, plus 8 DIP concave bottom ears.
            let bottom_y = y + h;
            let ear = (8.0 * scale * dpi).min(h * 0.5);
            // SAFETY: Direct2D brushes and clip live for the duration of the draw calls.
            unsafe {
                dc.PushAxisAlignedClip(
                    &D2D_RECT_F {
                        left: x,
                        top: y,
                        right: x + w,
                        bottom: bottom_y,
                    },
                    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                );
                canvas.fill_rounded(x, y, w, h + r, r, fill)?;
                let border_brush = dc.CreateSolidColorBrush(&border_f, None)?;
                let rect = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: x + stroke * 0.5,
                        top: y + stroke * 0.5,
                        right: x + w - stroke * 0.5,
                        bottom: bottom_y + r,
                    },
                    radiusX: (r - stroke * 0.5).max(0.0),
                    radiusY: (r - stroke * 0.5).max(0.0),
                };
                dc.DrawRoundedRectangle(&rect, &border_brush, stroke, None);
                if let Some(hl) = highlight {
                    let hl_f = color_f(hl);
                    let hl_brush = dc.CreateSolidColorBrush(&hl_f, None)?;
                    dc.DrawLine(
                        Vector2::new(x + r, y + hl_offset),
                        Vector2::new(x + w - r, y + hl_offset),
                        &hl_brush,
                        stroke,
                        None,
                    );
                }
                dc.PopAxisAlignedClip();
            }
            paint_notch_ears(dc, x, bottom_y, w, ear, fill)?;
        }
    }
    Ok(())
}

fn paint_notch_ears(
    dc: &ID2D1DeviceContext,
    x: f32,
    bottom_y: f32,
    w: f32,
    ear: f32,
    fill: Color,
) -> Result<()> {
    if ear <= 0.5 {
        return Ok(());
    }
    let fill_f = color_f(fill);
    // SAFETY: Direct2D factory, geometries and brush live through the fill calls.
    unsafe {
        let factory = dc.GetFactory()?;
        let brush = dc.CreateSolidColorBrush(&fill_f, None)?;

        // Left concave ear: fills the corner between (x, bottom_y - ear), (x - ear, bottom_y), (x, bottom_y).
        let left_geo = factory.CreatePathGeometry()?;
        let sink = left_geo.Open()?;
        sink.BeginFigure(Vector2::new(x, bottom_y - ear), D2D1_FIGURE_BEGIN_FILLED);
        sink.AddArc(&D2D1_ARC_SEGMENT {
            point: Vector2::new(x - ear, bottom_y),
            size: D2D_SIZE_F {
                width: ear,
                height: ear,
            },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
            arcSize: D2D1_ARC_SIZE_SMALL,
        });
        sink.AddLine(Vector2::new(x, bottom_y));
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        dc.FillGeometry(&left_geo, &brush, None);

        // Right concave ear: mirrors the left ear on the right bottom edge.
        let right_x = x + w;
        let right_geo = factory.CreatePathGeometry()?;
        let sink = right_geo.Open()?;
        sink.BeginFigure(
            Vector2::new(right_x, bottom_y - ear),
            D2D1_FIGURE_BEGIN_FILLED,
        );
        sink.AddArc(&D2D1_ARC_SEGMENT {
            point: Vector2::new(right_x + ear, bottom_y),
            size: D2D_SIZE_F {
                width: ear,
                height: ear,
            },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
            arcSize: D2D1_ARC_SIZE_SMALL,
        });
        sink.AddLine(Vector2::new(right_x, bottom_y));
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        dc.FillGeometry(&right_geo, &brush, None);
    }
    Ok(())
}

fn paint_play_triangle(
    dc: &ID2D1DeviceContext,
    cx: f32,
    cy: f32,
    w: f32,
    h: f32,
    color: Color,
) -> Result<()> {
    let fill_f = color_f(color);
    let left = cx - w * 0.42;
    let right = cx + w * 0.58;
    let top = cy - h * 0.5;
    let bottom = cy + h * 0.5;
    // SAFETY: Direct2D factory, geometry and brush live through FillGeometry.
    unsafe {
        let factory = dc.GetFactory()?;
        let brush = dc.CreateSolidColorBrush(&fill_f, None)?;
        let geo = factory.CreatePathGeometry()?;
        let sink = geo.Open()?;
        sink.BeginFigure(Vector2::new(left, top), D2D1_FIGURE_BEGIN_FILLED);
        sink.AddLine(Vector2::new(right, cy));
        sink.AddLine(Vector2::new(left, bottom));
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        dc.FillGeometry(&geo, &brush, None);
    }
    Ok(())
}

fn paint_start_grid(canvas: &Canvas<'_>, x: f32, y: f32, size: f32) -> Result<()> {
    let inset = size * 0.125;
    let inner = (size - 2.0 * inset).max(4.0);
    let gap = (inner * 0.11).max(1.5);
    let cell = (inner - gap) * 0.5;
    let radius = (cell * 0.13).max(1.0);
    for row in 0..2 {
        for col in 0..2 {
            let cx = x + inset + (col as f32) * (cell + gap);
            let cy = y + inset + (row as f32) * (cell + gap);
            canvas.fill_rounded(cx, cy, cell, cell, radius, ink_primary())?;
        }
    }
    Ok(())
}

fn paint_fallback_app(
    canvas: &Canvas<'_>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    label: &str,
) -> Result<()> {
    let initial = label
        .chars()
        .find(|c| c.is_alphanumeric())
        .unwrap_or('•')
        .to_uppercase()
        .to_string();
    canvas.fill_rounded(
        x,
        y,
        w,
        h,
        radius,
        Color {
            A: 255,
            R: 48,
            G: 54,
            B: 68,
        },
    )?;
    let style = TextStyle {
        size: (w * 0.52).max(9.0),
        bold: true,
        mono: false,
        color: ink_primary(),
    };
    let (tw, th) = canvas.measure(&initial, style, w)?;
    canvas.text(&initial, style, x + (w - tw) * 0.5, y + (h - th) * 0.5, w)?;
    Ok(())
}

fn paint_circle(canvas: &Canvas<'_>, cx: f32, cy: f32, radius: f32, color: Color) -> Result<()> {
    let fill = color_f(color);
    // SAFETY: Direct2D brush lives for the duration of FillEllipse.
    unsafe {
        let brush = canvas.dc().CreateSolidColorBrush(&fill, None)?;
        canvas.dc().FillEllipse(
            &D2D1_ELLIPSE {
                point: Vector2::new(cx, cy),
                radiusX: radius,
                radiusY: radius,
            },
            &brush,
        );
    }
    Ok(())
}

/// Geometry parameters (in physical pixels, horizontal frame) for a bulged pill.
/// Shared between `paint_bulged_pill` (Direct2D chrome) and `BulgedPillSource`
/// (DirectComposition glass backdrop clip) so both trace the exact same silhouette.
#[derive(Clone, Copy)]
struct BulgedPillGeom {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    bulge_cx: f32,
    bulge_h: f32,
    bulge_hw: f32,
    style: BarStyle,
    position: BarPosition,
    across_px: f32,
}

impl BulgedPillGeom {
    fn lift_at(&self, px: f32) -> f32 {
        if self.bulge_hw <= 0.0 || self.bulge_h <= 0.0 {
            return 0.0;
        }
        let top_left = self.x + self.r;
        let top_right = (self.x + self.w - self.r).max(top_left);
        let dx = (px.clamp(top_left, top_right) - self.bulge_cx).abs();
        if dx >= self.bulge_hw {
            return 0.0;
        }
        let t = dx / self.bulge_hw;
        self.bulge_h * 0.5 * (1.0 + (std::f32::consts::PI * t).cos())
    }

    fn build_path(
        &self,
        factory: &ID2D1Factory,
        inset: f32,
    ) -> windows::core::Result<ID2D1PathGeometry> {
        let bottom_y = self.y + self.h;
        let right_x = self.x + self.w;
        let top_left = self.x + self.r;
        let top_right = (right_x - self.r).max(top_left);
        let bulge_l = (self.bulge_cx - self.bulge_hw).clamp(top_left, top_right);
        let bulge_r = (self.bulge_cx + self.bulge_hw).clamp(top_left, top_right);

        // Where the straight top edge meets each rounded end: how far the hump lifts it
        // and how steeply it is still climbing there (toward the pill's middle). The end
        // caps start from these so the edge stays one smooth curve into the corner.
        let lift_l = self.lift_at(top_left);
        let lift_r = self.lift_at(top_right);
        let slope_l = (self.lift_at(top_left + 1.0) - lift_l).clamp(0.0, 1.0);
        let slope_r = (self.lift_at(top_right - 1.0) - lift_r).clamp(0.0, 1.0);
        // Control-point distance that makes a cubic Bézier a quarter circle.
        const KAPPA: f32 = 0.552_284_8;

        let ix = self.x + inset;
        let iy = self.y + inset;
        let irx = right_x - inset;
        let iby = match self.style {
            BarStyle::Floating => bottom_y - inset,
            BarStyle::Notch => bottom_y,
        };
        let ir = (self.r - inset).max(0.0);

        // SAFETY: Direct2D factory and path sink are valid for the duration of construction.
        unsafe {
            let geo = factory.CreatePathGeometry()?;
            let sink = geo.Open()?;
            sink.BeginFigure(Vector2::new(ix + ir, iy - lift_l), D2D1_FIGURE_BEGIN_FILLED);
            if bulge_r > bulge_l + 1.0 {
                if bulge_l > ix + ir + 0.5 {
                    sink.AddLine(Vector2::new(bulge_l, iy));
                }
                const STEPS: usize = 48;
                for step in 1..=STEPS {
                    let frac = step as f32 / STEPS as f32;
                    let sx = bulge_l + (bulge_r - bulge_l) * frac;
                    let sy = iy - self.lift_at(sx);
                    sink.AddLine(Vector2::new(sx, sy));
                }
            }
            sink.AddLine(Vector2::new(irx - ir, iy - lift_r));
            // Top-right corner: leaves the top edge along the hump's own slope
            // and lands vertically on the side (a plain quarter circle at rest).
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: Vector2::new(irx - ir + KAPPA * ir, iy - lift_r + KAPPA * ir * slope_r),
                point2: Vector2::new(irx, iy + ir - KAPPA * (ir + lift_r)),
                point3: Vector2::new(irx, iy + ir),
            });
            match self.style {
                BarStyle::Floating => {
                    sink.AddLine(Vector2::new(irx, iby - ir));
                    sink.AddArc(&D2D1_ARC_SEGMENT {
                        point: Vector2::new(irx - ir, iby),
                        size: D2D_SIZE_F {
                            width: ir,
                            height: ir,
                        },
                        rotationAngle: 0.0,
                        sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                        arcSize: D2D1_ARC_SIZE_SMALL,
                    });
                    sink.AddLine(Vector2::new(ix + ir, iby));
                    sink.AddArc(&D2D1_ARC_SEGMENT {
                        point: Vector2::new(ix, iby - ir),
                        size: D2D_SIZE_F {
                            width: ir,
                            height: ir,
                        },
                        rotationAngle: 0.0,
                        sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                        arcSize: D2D1_ARC_SIZE_SMALL,
                    });
                }
                BarStyle::Notch => {
                    sink.AddLine(Vector2::new(irx, iby));
                    sink.AddLine(Vector2::new(ix, iby));
                }
            }
            sink.AddLine(Vector2::new(ix, iy + ir));
            // Top-left corner, mirrored: up the side and into the hump's slope.
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: Vector2::new(ix, iy + ir - KAPPA * (ir + lift_l)),
                point2: Vector2::new(ix + ir - KAPPA * ir, iy - lift_l + KAPPA * ir * slope_l),
                point3: Vector2::new(ix + ir, iy - lift_l),
            });
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            sink.Close()?;
            Ok(geo)
        }
    }

    fn build_window_geometry(
        &self,
        factory: &ID2D1Factory,
    ) -> windows::core::Result<ID2D1Geometry> {
        let path = self.build_path(factory, 0.0)?;
        if self.position == BarPosition::Bottom {
            return path.cast();
        }
        let (flip, shift) = if self.position == BarPosition::Left {
            (-1.0, self.across_px)
        } else {
            (1.0, 0.0)
        };
        let turned = Matrix3x2 {
            M11: 0.0,
            M12: 1.0,
            M21: flip,
            M22: 0.0,
            M31: shift,
            M32: 0.0,
        };
        // SAFETY: `factory` and `path` belong to the same Direct2D factory.
        let transformed = unsafe { factory.CreateTransformedGeometry(&path, &turned)? };
        transformed.cast()
    }
}

#[windows::core::implement(IGeometrySource2D, IGeometrySource2DInterop)]
struct BulgedPillSource {
    factory: ID2D1Factory,
    geom: BulgedPillGeom,
}

impl IGeometrySource2D_Impl for BulgedPillSource_Impl {}

impl IGeometrySource2DInterop_Impl for BulgedPillSource_Impl {
    fn GetGeometry(&self) -> windows::core::Result<ID2D1Geometry> {
        self.geom.build_window_geometry(&self.factory)
    }

    fn TryGetGeometryUsingFactory(
        &self,
        factory: windows::core::Ref<'_, ID2D1Factory>,
    ) -> windows::core::Result<ID2D1Geometry> {
        let f = factory.as_ref().unwrap_or(&self.factory);
        self.geom.build_window_geometry(f)
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_bulged_pill(
    dc: &ID2D1DeviceContext,
    _layout: &BarLayout,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    bulge: PillBulge,
    style: BarStyle,
    fill: Color,
    border: Color,
    highlight: Option<Color>,
    hl_offset: f32,
    scale: f32,
    dpi: f32,
    stroke: f32,
) -> Result<()> {
    let fill_f = color_f(fill);
    let border_f = color_f(border);
    let bottom_y = y + h;
    let right_x = x + w;
    let top_left = x + r;
    let top_right = (right_x - r).max(top_left);

    let geom = BulgedPillGeom {
        x,
        y,
        w,
        h,
        r,
        bulge_cx: bulge.center_x * dpi,
        bulge_h: bulge.height * dpi,
        bulge_hw: bulge.half_width * dpi,
        style,
        position: BarPosition::Bottom,
        across_px: 0.0,
    };

    // SAFETY: Direct2D factory, geometries and brushes live through the draw calls.
    unsafe {
        let factory = dc.GetFactory()?;
        let fill_brush = dc.CreateSolidColorBrush(&fill_f, None)?;
        let border_brush = dc.CreateSolidColorBrush(&border_f, None)?;

        let fill_geo = geom.build_path(&factory, 0.0)?;
        dc.FillGeometry(&fill_geo, &fill_brush, None);
        let stroke_geo = geom.build_path(&factory, stroke * 0.5)?;
        dc.DrawGeometry(&stroke_geo, &border_brush, stroke, None);

        if let Some(hl) = highlight {
            let hl_f = color_f(hl);
            let hl_brush = dc.CreateSolidColorBrush(&hl_f, None)?;
            let mut prev = Vector2::new(top_left, y + hl_offset - geom.lift_at(top_left));
            const HL_STEPS: usize = 36;
            for step in 1..=HL_STEPS {
                let frac = step as f32 / HL_STEPS as f32;
                let sx = top_left + (top_right - top_left) * frac;
                let next = Vector2::new(sx, y + hl_offset - geom.lift_at(sx));
                dc.DrawLine(prev, next, &hl_brush, stroke, None);
                prev = next;
            }
        }
    }

    if style == BarStyle::Notch {
        let ear = (8.0 * scale * dpi).min(h * 0.5);
        paint_notch_ears(dc, x, bottom_y, w, ear, fill)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pixel_core::bar::{BarShape, BarSpec, layout_bar};
    use windows::Win32::System::WinRT::{
        CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
        DispatcherQueueOptions,
    };

    #[test]
    fn glass_bulge_backdrop_builds_exact_composition_path_clip() -> Result<()> {
        // SAFETY: Private dispatcher queue on this test thread.
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let gfx = Gfx::new()?;
        let mut scene = BarScene::new(&gfx)?;
        let spec = BarSpec {
            shape: BarShape::Floating,
            scale_percent: 100,
            magnify_percent: 146,
            magnify_enabled: true,
            app_count: 5,
            ..BarSpec::default()
        };
        let rest = layout_bar(spec, None, 0.0);
        let target_x = rest.apps[1].icon.x + rest.apps[1].icon.width * 0.5;
        let bulged = layout_bar(spec, Some(target_x), 1.0);
        assert!(bulged.bulge.is_some());

        let state = BarRenderState {
            pointer: Some(target_x),
            style: BarStyle::Floating,
            background: BarBackground::Glass,
            apps: Vec::new(),
            webs: Vec::new(),
            media: None,
            limits: BarLimitsData::default(),
            weather: None,
            extras: Vec::new(),
            network: Network::Offline,
            volume: Volume {
                level: 2,
                percent: 50,
                muted: false,
            },
            tray_icons: Vec::new(),
            input_language: None,
            battery_percent: None,
            time_text: "12:00".to_owned(),
            date_text: "26/12/2026".to_owned(),
            selected_app: None,
        };

        scene.render(&gfx, &bulged, &state, 1.25, true)?;
        let Some(bd) = scene.backdrop.as_ref() else {
            anyhow::bail!("glass backdrop not created");
        };
        assert!(bd.attached);
        assert!(bd.using_path_clip);
        assert!(
            bd.last_path_key.is_some(),
            "CompositionPath::Create(&BulgedPillSource) must succeed"
        );

        scene.render(&gfx, &rest, &state, 1.25, true)?;
        let Some(bd) = scene.backdrop.as_ref() else {
            anyhow::bail!("glass backdrop not kept");
        };
        assert!(bd.attached);
        assert!(!bd.using_path_clip);
        Ok(())
    }
}
