#![windows_subsystem = "windows"]
//! VideoHunter: sæt et link ind fra browseren, og gem videoen på pc'en. Samme stil som Hotwire, bare mørkere.

mod dialog;
mod engine;
mod history;
mod icon;
mod link;
mod renew;
mod sniff;
mod sound;

use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Margin, RichText, Stroke, Vec2};
use engine::{Found, Lookup, Progress, State, Stop, Stream, Target, View, Want};
use history::History;
use sniff::Watch;
use std::collections::VecDeque;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

// ------------------------------------------------------------------ udseende

const BG: Color32 = Color32::from_rgb(7, 7, 9);
const SIDE: Color32 = Color32::from_rgb(10, 10, 13);
const CARD: Color32 = Color32::from_rgb(15, 15, 19);
const BORDER: Color32 = Color32::from_rgb(31, 31, 39);
const FG: Color32 = Color32::from_rgb(240, 240, 245);
const DIM: Color32 = Color32::from_rgb(143, 144, 157);
const ACCENT: Color32 = Color32::from_rgb(240, 72, 150);
const ACCENT_HOVER: Color32 = Color32::from_rgb(255, 102, 170);
const ON_ACCENT: Color32 = Color32::from_rgb(20, 10, 16);
const GOOD: Color32 = Color32::from_rgb(120, 220, 120);
const WARN: Color32 = Color32::from_rgb(255, 184, 77);
const BAD: Color32 = Color32::from_rgb(255, 99, 99);
const BTN: Color32 = Color32::from_rgb(24, 24, 30);
const BTN_HOVER: Color32 = Color32::from_rgb(36, 36, 45);
/// Baggrund for det, der er valgt.
const PINK_DARK: Color32 = Color32::from_rgb(46, 17, 32);

fn semi(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semi".into()))
}
fn black(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("black".into()))
}

fn setup_style(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let add = |fonts: &mut egui::FontDefinitions, name: &'static str, file: &str| -> Option<&'static str> {
        let bytes = std::fs::read(format!(r"C:\Windows\Fonts\{file}")).ok()?;
        fonts.font_data.insert(name.into(), Arc::new(egui::FontData::from_owned(bytes)));
        Some(name)
    };
    let prop = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let mono = fonts.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();
    let sym = add(&mut fonts, "symbols", "seguisym.ttf");
    let with = |first: Option<&str>, base: &[String]| -> Vec<String> {
        first.into_iter().map(String::from).chain(base.iter().cloned()).chain(sym.map(String::from)).collect()
    };
    let ui = add(&mut fonts, "segoe", "segoeui.ttf");
    let sb = add(&mut fonts, "segoe-semi", "seguisb.ttf").or(ui);
    let bl = add(&mut fonts, "segoe-black", "seguibl.ttf").or(sb);
    let mo = add(&mut fonts, "consolas", "consola.ttf");
    fonts.families.insert(FontFamily::Proportional, with(ui, &prop));
    fonts.families.insert(FontFamily::Monospace, with(mo, &mono));
    fonts.families.insert(FontFamily::Name("semi".into()), with(sb, &prop));
    fonts.families.insert(FontFamily::Name("black".into()), with(bl, &prop));
    ctx.set_fonts(fonts);

    ctx.global_style_mut(|s| {
        let v = &mut s.visuals;
        *v = egui::Visuals::dark();
        v.panel_fill = BG;
        v.window_fill = CARD;
        v.extreme_bg_color = BTN;
        v.override_text_color = Some(FG);
        v.selection.bg_fill = ACCENT.gamma_multiply(0.75);
        v.window_shadow = egui::Shadow::NONE;
        for (w, fill) in [
            (&mut v.widgets.inactive, BTN),
            (&mut v.widgets.hovered, BTN_HOVER),
            (&mut v.widgets.active, BTN_HOVER),
            (&mut v.widgets.open, BTN_HOVER),
        ] {
            w.weak_bg_fill = fill;
            w.bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0, BORDER);
            w.corner_radius = CornerRadius::same(10);
            w.fg_stroke = Stroke::new(1.0, FG);
        }
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(58, 58, 72));
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
        s.spacing.button_padding = Vec2::new(14.0, 7.0);
        s.spacing.interact_size.y = 32.0;
        s.spacing.item_spacing = Vec2::new(10.0, 8.0);
        s.spacing.scroll = egui::style::ScrollStyle::thin();
        s.text_styles.insert(egui::TextStyle::Body, FontId::proportional(14.5));
        s.text_styles.insert(egui::TextStyle::Button, FontId::proportional(14.5));
        s.text_styles.insert(egui::TextStyle::Monospace, FontId::monospace(13.0));
    });
}

fn card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::NONE.fill(CARD).stroke(Stroke::new(1.0, BORDER)).corner_radius(16).inner_margin(Margin::same(18)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui);
    });
}

fn page_title(ui: &mut egui::Ui, title: &str, sub: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(title).font(semi(28.0)));
    ui.label(RichText::new(sub).color(DIM));
    ui.add_space(16.0);
}

/// Tekst på én linje, der slutter med … hvis den er for lang.
fn text_line(ui: &egui::Ui, at: egui::Pos2, width: f32, text: &str, font: FontId, color: Color32) {
    let mut job = egui::text::LayoutJob::simple_singleline(text.into(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(at, galley, color);
}

fn plain_button(text: &str, height: f32) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text).font(semi(14.0))).min_size(Vec2::new(0.0, height))
}

/// En tynd bjælke uden kant. Er der intet at måle endnu, glider et stykke stille frem og tilbage.
fn bar(ui: &mut egui::Ui, part: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 5.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 2.5, BTN_HOVER);
    let (from, wide) = if part > 0.0 {
        (0.0, (rect.width() * part.min(1.0)).max(5.0))
    } else {
        ui.ctx().request_repaint_after(FRAME);
        let wide = rect.width() * 0.22;
        let swing = 0.5 - 0.5 * (ui.input(|i| i.time) * 1.8).cos() as f32;
        ((rect.width() - wide) * swing, wide)
    };
    fill(ui, egui::Rect::from_min_size(rect.min + Vec2::new(from, 0.0), Vec2::new(wide, 5.0)), 2.5);
}

/// Den lyserøde del af en bjælke. Den må slutte midt i en pixel, ellers flytter den sig i små hop.
fn fill(ui: &egui::Ui, rect: egui::Rect, round: f32) {
    ui.painter().add(egui::epaint::RectShape::filled(rect, round, ACCENT).with_round_to_pixels(false));
}

const FRAME: Duration = Duration::from_millis(16);

/// Fremdriften kommer i ryk; her glider den fra det ene tal til det næste.
#[derive(Clone, Copy)]
struct Glide {
    shown: f32,
    goal: f32,
    /// Hvornår målet sidst flyttede sig, og hvor længe der plejer at gå.
    moved: f64,
    gap: f64,
    seen: f64,
}

impl Glide {
    fn new(goal: f32, now: f64) -> Self {
        Self { shown: goal, goal, moved: now, gap: 0.5, seen: now }
    }
    /// Kommer aldrig foran det rigtige tal, og går kun tilbage, når der startes forfra.
    fn step(&mut self, goal: f32, now: f64) -> f32 {
        if goal < self.goal {
            *self = Self::new(goal, now);
        } else if goal > self.goal {
            self.gap = self.gap * 0.7 + (now - self.moved) * 0.3;
            (self.goal, self.moved) = (goal, now);
        }
        let pace = self.gap.clamp(0.35, 1.5);
        self.shown += (self.goal - self.shown) * (1.0 - (-(now - self.seen) / pace).exp()) as f32;
        self.seen = now;
        self.shown
    }
}

/// Hvor langt en hentning skal vises. Flisen og rækken nedenunder deler tallet.
fn glide(ctx: &egui::Context, job: &Arc<Mutex<Progress>>, goal: f32) -> f32 {
    let (id, now) = (egui::Id::unique(("fremdrift", Arc::as_ptr(job) as usize)), ctx.input(|i| i.time));
    let mut g = ctx.data(|d| d.get_temp::<Glide>(id)).unwrap_or(Glide::new(goal, now));
    let shown = g.step(goal, now);
    ctx.data_mut(|d| d.insert_temp(id, g));
    if goal - shown > 0.0002 {
        ctx.request_repaint_after(FRAME);
    }
    shown
}

/// Skyderen under et preview. `cut` er det stykke, der er valgt. Giver også, hvor på bjælken (0 til 1) musen holder.
fn seek_bar(ui: &mut egui::Ui, part: f32, on: bool, cut: Option<(f32, f32)>) -> (egui::Response, Option<f32>) {
    let sense = if on { egui::Sense::click_and_drag() } else { egui::Sense::hover() };
    let (rect, r) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 24.0), sense);
    let (left, right) = (rect.left() + 10.0, rect.right() - 10.0);
    let hot = on && (r.hovered() || r.is_pointer_button_down_on());
    let line = egui::Rect::from_min_max(egui::pos2(left, rect.center().y - 2.5), egui::pos2(right, rect.center().y + 2.5));
    let x = left + (right - left) * part.clamp(0.0, 1.0);
    let p = ui.painter();
    p.rect_filled(line, 2.5, BTN_HOVER);
    p.rect_filled(line.with_max_x(x), 2.5, ACCENT);
    if let Some((a, b)) = cut {
        let at = |t: f32| left + (right - left) * t.clamp(0.0, 1.0);
        p.rect_filled(egui::Rect::from_x_y_ranges(at(a)..=at(b), rect.center().y + 6.0..=rect.center().y + 9.0), 1.5, WARN);
    }
    if on {
        p.circle_filled(egui::pos2(x, rect.center().y), if hot { 8.5 } else { 7.0 }, Color32::WHITE);
    }
    let at = r.interact_pointer_pos().map(|m| ((m.x - left) / (right - left)).clamp(0.0, 1.0));
    (r.on_hover_cursor(egui::CursorIcon::PointingHand), at)
}

/// Et lille rundt kryds, der tømmer et felt.
fn round_cross(ui: &mut egui::Ui) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(24.0), egui::Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Remove the link"));
    let (hot, at) = (r.hovered() || r.has_focus(), rect.center());
    ui.painter().circle_filled(at, 11.0, if hot { ACCENT } else { BTN_HOVER });
    let line = Stroke::new(1.7, if hot { ON_ACCENT } else { DIM });
    for d in [Vec2::splat(3.6), Vec2::new(3.6, -3.6)] {
        ui.painter().line_segment([at - d, at + d], line);
    }
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// En kontakt med en forklaring ved siden af. Hele linjen kan trykkes på.
fn switch(ui: &mut egui::Ui, on: &mut bool, text: &str) -> bool {
    let (rect, r) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), egui::Sense::click());
    if r.clicked() {
        *on = !*on;
    }
    let t = ui.ctx().animate_bool(r.id, *on);
    let track = egui::Rect::from_center_size(egui::pos2(rect.right() - 21.0, rect.center().y), Vec2::new(42.0, 24.0));
    ui.painter().rect_filled(track, 12.0, BTN_HOVER.lerp_to_gamma(ACCENT, t));
    ui.painter().circle_filled(egui::pos2(track.left() + 12.0 + 18.0 * t, track.center().y), 8.5, Color32::WHITE);
    text_line(ui, egui::pos2(rect.left(), rect.center().y - 10.0), rect.width() - 60.0, text, FontId::proportional(14.5), FG);
    r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

const OLD_BUTTON: &str = "Your browser still runs an old version of the VideoHunter extension, so videos don’t show up by themselves. Open chrome://extensions in the browser and press the round reload arrow on VideoHunter. You only have to do this once.";

/// En række valg, hvor ét er slået til. Giver nøglen på det, der blev trykket på.
fn choose(ui: &mut egui::Ui, icon: Option<(&str, &str)>, items: impl Iterator<Item = (&'static str, &'static str)>, now: &str) -> Option<&'static str> {
    let mut hit = None;
    egui::Frame::NONE.fill(BG).stroke(Stroke::new(1.0, BORDER)).corner_radius(11).inner_margin(Margin::same(4)).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.spacing_mut().button_padding.x = 10.0;
            if let Some((icon, hint)) = icon {
                ui.add_space(8.0);
                ui.label(RichText::new(icon).color(DIM)).on_hover_text(hint);
            }
            for (key, label) in items {
                let on = now == key;
                let b = egui::Button::new(RichText::new(label).font(semi(13.5)).color(if on { ACCENT_HOVER } else { DIM }))
                    .fill(if on { PINK_DARK } else { Color32::TRANSPARENT })
                    .stroke(Stroke::NONE)
                    .corner_radius(8)
                    .min_size(Vec2::new(0.0, 32.0));
                if ui.add(b).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && !on {
                    hit = Some(key);
                }
            }
        });
    });
    hit
}

fn nav_item(ui: &mut egui::Ui, icon: &str, label: &str, count: usize, on: bool) -> bool {
    let (rect, r) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 40.0), egui::Sense::click());
    let p = ui.painter();
    if on {
        p.rect_filled(rect, 10.0, PINK_DARK);
    } else if r.hovered() {
        p.rect_filled(rect, 10.0, BTN);
    }
    let left = rect.left_center();
    p.text(left + Vec2::new(22.0, 0.0), egui::Align2::CENTER_CENTER, icon, semi(16.0), if on { ACCENT } else { DIM });
    p.text(left + Vec2::new(42.0, 0.0), egui::Align2::LEFT_CENTER, label, semi(14.5), if on || r.hovered() { FG } else { DIM });
    if count > 0 {
        let dot = rect.right_center() - Vec2::new(20.0, 0.0);
        p.circle_filled(dot, 10.0, ACCENT);
        p.text(dot, egui::Align2::CENTER_CENTER, count, semi(12.0), ON_ACCENT);
    }
    r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

fn badge(ui: &mut egui::Ui, text: &str, good: bool) {
    let color = if good { GOOD } else { WARN };
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(8.0, 20.0), egui::Sense::hover());
        ui.painter().circle_filled(rect.center(), 7.0, color.gamma_multiply(0.18));
        ui.painter().circle_filled(rect.center(), 3.5, color);
        ui.label(RichText::new(text).size(13.0).color(DIM));
    });
}

fn pink_button(ui: &mut egui::Ui, text: &str, size: Vec2, on: bool) -> bool {
    ui.scope(|ui| {
        // Bliver lysere under musen i stedet for at få en kant.
        let hot = on && ui.rect_contains_pointer(egui::Rect::from_min_size(ui.next_widget_position() - Vec2::new(0.0, size.y / 2.0), size));
        let b = egui::Button::new(RichText::new(text).font(semi(15.5)).color(if on { ON_ACCENT } else { DIM }))
            .fill(if hot { ACCENT_HOVER } else if on { ACCENT } else { BTN })
            .stroke(Stroke::NONE)
            .corner_radius(11)
            .min_size(size);
        ui.add_enabled(on, b).on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
    })
    .inner
}

/// Et lille billede af videoen, eller et tomt felt med en trekant, indtil det er hentet.
fn picture(ui: &egui::Ui, thumb: &mut Thumb, rect: egui::Rect, radius: CornerRadius, tint: Color32) {
    if let Some(tex) = thumb.texture(ui.ctx()) {
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        ui.painter().add(egui::epaint::RectShape::filled(rect, radius, tint).with_texture(tex, uv));
    } else {
        ui.painter().rect_filled(rect, radius, BTN);
    }
}

/// Mærket øverst på et billede, der viser, om videoen er valgt.
fn tick(ui: &egui::Ui, center: egui::Pos2, on: bool, hot: bool) {
    let p = ui.painter();
    if on {
        p.circle_filled(center, 12.0, if hot { ACCENT_HOVER } else { ACCENT });
        let line = [Vec2::new(-4.6, 0.3), Vec2::new(-1.4, 3.6), Vec2::new(4.8, -3.4)].map(|v| center + v);
        p.add(egui::Shape::line(line.to_vec(), Stroke::new(2.2, ON_ACCENT)));
    } else {
        p.circle(center, 11.0, Color32::from_black_alpha(150), Stroke::new(1.8, if hot { ACCENT_HOVER } else { Color32::from_white_alpha(200) }));
    }
}

/// Lader Windows tegne titellinjen i samme farve som sidebjælken.
fn dark_title_bar(cc: &eframe::CreationContext<'_>) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(hwnd: isize, attribute: u32, value: *const u32, size: u32) -> i32;
    }
    let Ok(RawWindowHandle::Win32(h)) = cc.window_handle().map(|h| h.as_raw()) else { return };
    let rgb = |c: Color32| u32::from_le_bytes([c.r(), c.g(), c.b(), 0]);
    // 20: mørk titellinje, 34: kant, 35: baggrund. Ældre Windows siger nej, og så sker der intet.
    for (attribute, value) in [(20, 1), (34, rgb(BORDER)), (35, rgb(SIDE))] {
        // SAFETY: vinduet findes, og værdien er et u32, som alle tre indstillinger forventer.
        unsafe { DwmSetWindowAttribute(h.hwnd.get(), attribute, &value, 4) };
    }
}

/// En rund afspilknap midt på billedet.
fn play_mark(ui: &egui::Ui, center: egui::Pos2, radius: f32, hot: bool) {
    let p = ui.painter();
    p.circle_filled(center, radius, if hot { ACCENT } else { Color32::from_black_alpha(170) });
    let r = radius * 0.45;
    let tip = [Vec2::new(r * 1.1, 0.0), Vec2::new(-r * 0.7, r), Vec2::new(-r * 0.7, -r)].map(|v| center + v);
    p.add(egui::Shape::convex_polygon(tip.to_vec(), if hot { ON_ACCENT } else { Color32::WHITE }, Stroke::NONE));
}

fn length_text(s: f64) -> String {
    let s = s.round() as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

// ------------------------------------------------------------------ indstillinger

struct Settings {
    folder: PathBuf,
    quality: String,
    auto_paste: bool,
    subs: String,
    history: bool,
    auto_update: bool,
    /// Tag imod de videoer, man ser i browseren, uden at trykke på knappen.
    button_auto: bool,
    /// Skru op for lave videoer.
    louder: bool,
    /// Lyd i preview.
    sound: bool,
}

impl Settings {
    fn file() -> PathBuf {
        link::home().join("settings.json")
    }
    fn load() -> Self {
        let v: serde_json::Value = std::fs::read(Self::file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let home = PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default());
        Self {
            folder: v["folder"].as_str().map(PathBuf::from).unwrap_or_else(|| home.join("Downloads")),
            quality: engine::quality(v["quality"].as_str().unwrap_or("1080")).0.into(),
            auto_paste: v["auto_paste"].as_bool().unwrap_or(true),
            subs: v["subtitles"].as_str().unwrap_or("off").into(),
            history: v["history"].as_bool().unwrap_or(true),
            auto_update: v["auto_update"].as_bool().unwrap_or(true),
            button_auto: v["button_auto"].as_bool().unwrap_or(false),
            louder: v["louder"].as_bool().unwrap_or(true),
            sound: v["preview_sound"].as_bool().unwrap_or(false),
        }
    }
    fn save(&self) {
        let v = serde_json::json!({"folder": self.folder, "quality": self.quality, "auto_paste": self.auto_paste, "subtitles": self.subs, "history": self.history, "auto_update": self.auto_update, "button_auto": self.button_auto, "louder": self.louder, "preview_sound": self.sound});
        let file = Self::file();
        let _ = std::fs::create_dir_all(file.parent().unwrap());
        let _ = std::fs::write(file, format!("{v:#}"));
    }
}

// ------------------------------------------------------------------ kø

#[derive(Clone, Default)]
struct Thumb {
    data: Arc<Mutex<Option<Vec<u8>>>>,
    tex: Option<egui::TextureHandle>,
}

impl Thumb {
    fn texture(&mut self, ctx: &egui::Context) -> Option<egui::TextureId> {
        // Billedet bliver liggende: flisen og hentningen viser det hver for sig.
        if self.tex.is_none()
            && let Some(rgba) = self.data.lock().unwrap().as_deref()
        {
            let img = egui::ColorImage::from_rgba_unmultiplied([engine::THUMB.0, engine::THUMB.1], rgba);
            self.tex = Some(ctx.load_texture("thumb", img, egui::TextureOptions::LINEAR));
        }
        self.tex.as_ref().map(|t| t.id())
    }
}

/// Et billede, der skal hentes, når det kan ses.
#[derive(Clone)]
struct Pic {
    found: Found,
    page: String,
    data: Arc<Mutex<Option<Vec<u8>>>>,
    short: Arc<Mutex<Option<f64>>>,
    begun: Arc<AtomicBool>,
}

/// De billeder, der kan ses lige nu og mangler. Skiftes ud, hver gang vinduet tegnes, så en lang
/// liste ikke henter hundredvis af billeder, som ingen ser på.
type Wall = Arc<(Mutex<VecDeque<Pic>>, Condvar)>;

fn painter(wall: Wall, ctx: egui::Context) {
    loop {
        let pic = {
            let mut w = wall.0.lock().unwrap();
            loop {
                match w.pop_front() {
                    Some(p) => break p,
                    None => w = wall.1.wait(w).unwrap(),
                }
            }
        };
        if pic.begun.swap(true, Ordering::Relaxed) {
            continue;
        }
        let picture = engine::picture(&pic.found, &pic.page);
        *pic.data.lock().unwrap() = picture;
        ctx.request_repaint();
        let real = engine::shorter(&pic.found);
        *pic.short.lock().unwrap() = real;
        ctx.request_repaint();
    }
}

struct Choice {
    found: Found,
    /// Siden, videoen blev fundet på.
    page: String,
    on: bool,
    thumb: Thumb,
    /// Den rigtige længde, når siden kun giver en smagsprøve.
    short: Arc<Mutex<Option<f64>>>,
    pic: Pic,
    /// Kommet af sig selv, fordi den blev set i browseren.
    auto: bool,
    /// Hentningen, når der er trykket hent.
    job: Option<Arc<Mutex<Progress>>>,
}

impl Choice {
    fn progress(&self) -> Option<Progress> {
        self.job.as_ref().map(|j| j.lock().unwrap().clone())
    }
    /// Er i gang eller hentet. Gik det galt, kan den vælges igen.
    fn taken(&self) -> bool {
        self.progress().is_some_and(|p| !matches!(p.state, State::Failed(_) | State::Stopped))
    }
}

/// Det, afspilleren i baggrunden melder tilbage.
#[derive(Default)]
struct Screen {
    frame: Option<Vec<u8>>,
    pos: f64,
    length: Option<f64>,
    error: Option<String>,
    ended: bool,
    /// Videoen har ingen lyd.
    silent: bool,
}

/// En video, der vises, før den hentes.
struct Preview {
    /// Nummeret i listen over valg.
    at: usize,
    screen: Arc<Mutex<Screen>>,
    paused: Arc<AtomicBool>,
    sound: Arc<AtomicBool>,
    stop: Stop,
    /// Adressen, når den først er slået op, så spoling ikke skal slå den op igen.
    stream: Arc<Mutex<Option<Stream>>>,
    tex: Option<egui::TextureHandle>,
    drag: Option<f64>,
    /// Hvor et klip begynder og slutter, i sekunder.
    cut: (Option<f64>, Option<f64>),
    /// Et klip er lige lagt i kø.
    added: bool,
}

impl Preview {
    fn new(ctx: &egui::Context, at: usize, found: &Found, sound: bool) -> Self {
        let mut p = Self {
            at,
            screen: Arc::default(),
            paused: Arc::default(),
            sound: Arc::new(AtomicBool::new(sound)),
            stop: Stop::default(),
            stream: Arc::new(Mutex::new(found.stream.clone())),
            tex: None,
            drag: None,
            cut: (None, None),
            added: false,
        };
        p.start(ctx, found, 0.0);
        p
    }

    /// Afspiller fra `from` sekunder; det, der var i gang, stoppes.
    fn start(&mut self, ctx: &egui::Context, found: &Found, from: f64) {
        self.halt();
        let length = self.screen.lock().unwrap().length.or(found.duration);
        self.stop = Stop::default();
        self.screen = Arc::new(Mutex::new(Screen { pos: from, length, ..Default::default() }));
        let (screen, paused, stop, stream) = (self.screen.clone(), self.paused.clone(), self.stop.clone(), self.stream.clone());
        let (ctx, target, sound) = (ctx.clone(), found.target.clone(), self.sound.clone());
        thread::spawn(move || {
            let mut r = Ok(());
            // Adresserne holder kun en tid, så går det galt, slås videoen op igen, før der gives op.
            for again in [false, true] {
                let known = stream.lock().unwrap().clone().filter(|_| !again);
                let source = match known {
                    Some(s) => Ok(Some(s)),
                    None => engine::resolve(&target, &stop),
                };
                r = source.and_then(|s| {
                    let Some(s) = s else { return Ok(()) };
                    *stream.lock().unwrap() = Some(s.clone());
                    engine::play(&s, from, &stop, &paused, &sound, |v| {
                        let mut sc = screen.lock().unwrap();
                        match v {
                            View::Frame(f, t) => (sc.frame, sc.pos) = (Some(f), t),
                            View::Length(l) => sc.length = Some(l),
                            View::Silent => sc.silent = true,
                        }
                        drop(sc);
                        ctx.request_repaint();
                    })
                });
                if r.is_ok() || stop.stopped() {
                    break;
                }
            }
            let mut sc = screen.lock().unwrap();
            sc.ended = true;
            sc.error = r.err();
            drop(sc);
            ctx.request_repaint();
        });
    }

    fn halt(&self) {
        let stop = self.stop.clone();
        thread::spawn(move || stop.stop());
    }
}

/// Det, der blev trykket på i preview-vinduet.
enum Do {
    Nothing,
    Close,
    Show(usize),
    /// Hele videoen, eller kun et stykke af den.
    Fetch(Option<(f64, Option<f64>)>),
}

struct Job {
    title: String,
    page: String,
    target: Target,
    folder: PathBuf,
    want: Want,
    thumb: Thumb,
    pic: Pic,
    /// Rækkens højde, sidst den blev tegnet.
    tall: f32,
    progress: Arc<Mutex<Progress>>,
    stop: Stop,
}

impl Job {
    fn state(&self) -> State {
        self.progress.lock().unwrap().state.clone()
    }
    fn active(&self) -> bool {
        matches!(self.state(), State::Waiting | State::Working)
    }
}

/// Det, en arbejdstråd skal bruge for at hente en video.
struct Work {
    title: String,
    page: String,
    target: Target,
    folder: PathBuf,
    want: Want,
    /// Skal med i historikken.
    log: bool,
    progress: Arc<Mutex<Progress>>,
    stop: Stop,
}

type Queue = Arc<(Mutex<VecDeque<Work>>, Condvar)>;

/// Dem, der venter, i den rækkefølge de bliver hentet.
fn line_up(queue: &Queue) -> Vec<Arc<Mutex<Progress>>> {
    queue.0.lock().unwrap().iter().filter(|w| !w.stop.stopped()).map(|w| w.progress.clone()).collect()
}

fn place_text(place: Option<usize>) -> String {
    match place {
        Some(0) => "Next in line".into(),
        Some(n) => format!("Number {} in line", n + 1),
        None => "Starting…".into(),
    }
}

fn worker(queue: Queue, history: History, ctx: egui::Context) {
    loop {
        let work = {
            let mut q = queue.0.lock().unwrap();
            loop {
                match q.pop_front() {
                    Some(w) => break w,
                    None => q = queue.1.wait(q).unwrap(),
                }
            }
        };
        if work.stop.stopped() {
            continue; // stoppet, mens den ventede; det står der allerede
        }
        {
            *work.progress.lock().unwrap() = Progress { state: State::Working, text: "Starting…".into(), part: 0.0 };
            ctx.request_repaint();
        }
        let state = engine::download(&work.target, &work.folder, &work.want, &work.stop, |text, part| {
            let mut p = work.progress.lock().unwrap();
            (p.text, p.part) = (text, part);
            drop(p);
            ctx.request_repaint();
        });
        if let State::Done { file, existed: false } = &state
            && work.log
        {
            history.add(history::Entry { title: work.title, file: file.clone(), page: work.page, quality: engine::quality(&work.want.quality).1.into(), when: history::now() });
        }
        work.progress.lock().unwrap().state = state;
        ctx.request_repaint();
    }
}

// ------------------------------------------------------------------ programmet

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Fetch,
    History,
    Settings,
}

/// Svarene for hvert link, efterhånden som de kommer, og om det var det sidste.
#[derive(Default)]
struct Answers {
    replies: Vec<(String, Result<Option<Lookup>, String>)>,
    done: bool,
}

#[derive(Clone, PartialEq)]
enum Update {
    Idle,
    Busy,
    Done(Result<String, String>),
}

const WAIT: &str = "Wait until the downloads are finished.";

/// En besked med en knap til højre, eller en snurretop, mens der arbejdes (ingen knap).
fn action_row(ui: &mut egui::Ui, button: Option<&str>, on: bool, text: &str, color: Color32) -> bool {
    let mut clicked = false;
    ui.horizontal(|ui| {
        ui.set_min_height(38.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            match button {
                Some(b) => clicked = ui.add_enabled(on, plain_button(b, 36.0)).on_disabled_hover_text(WAIT).clicked(),
                None => {
                    ui.add(egui::Spinner::new().size(20.0).color(ACCENT));
                }
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(RichText::new(text).size(13.0).color(color)).wrap());
            });
        });
    });
    clicked
}

/// Nye udgaver af VideoHunter selv.
#[derive(Clone, PartialEq)]
enum Renew {
    Idle,
    Checking,
    Newest,
    Loading(String, f32),
    /// Sat ind, og bruges fra næste start.
    Ready(String),
    Failed(String),
}

/// Leder efter en ny udgave og sætter den ind. Kører ved siden af vinduet.
fn renew_self(state: &Mutex<Renew>, ctx: &egui::Context) {
    let show = |r: Renew| {
        *state.lock().unwrap() = r;
        ctx.request_repaint();
    };
    let end = match renew::check() {
        Ok(None) => Renew::Newest,
        Ok(Some(n)) => {
            show(Renew::Loading(n.version.clone(), 0.0));
            match renew::install(&n, &renew::own_exe(), |p| show(Renew::Loading(n.version.clone(), p))) {
                Ok(()) => Renew::Ready(n.version),
                Err(e) => Renew::Failed(e),
            }
        }
        Err(e) => Renew::Failed(e),
    };
    show(end);
}

struct Search {
    links: usize,
    /// Det link, der søges på lige nu.
    at: Arc<AtomicUsize>,
    /// (link, forklaring) for dem, der ikke gav noget.
    failed: Vec<(String, String)>,
    watch: Arc<Watch>,
    /// Det, der findes, skal øverst i listen.
    front: bool,
    begun: Instant,
    /// Foregår i et browservindue, hvor brugeren selv trykker play.
    shown: bool,
    stop: Stop,
    answers: Arc<Mutex<Answers>>,
}

struct App {
    page: Page,
    settings: Settings,
    url: String,
    last_clip: String,
    focused: bool,
    message: Option<(String, Color32)>,
    search: Option<Search>,
    /// Det sidste link, der er søgt på.
    looked: String,
    /// Links fra browserknappen, der venter på at blive søgt på.
    incoming: Arc<Mutex<Vec<link::Sent>>>,
    /// Browseren kører en gammel udgave af udvidelsen.
    old_button: Arc<AtomicBool>,
    /// Opslaget af de videoer, der bliver set i browseren. Går i baggrunden, så man kan søge imens.
    auto: Option<Search>,
    history: History,
    update: Arc<Mutex<Update>>,
    renew: Arc<Mutex<Renew>>,
    button_ready: bool,
    button_error: Option<String>,
    /// De videoer på siden, der kan vælges imellem.
    choices: Vec<Choice>,
    duplicates: usize,
    /// Ord, som titlerne i listen skal indeholde.
    filter: String,
    wall: Wall,
    preview: Option<Preview>,
    jobs: Vec<Job>,
    queue: Queue,
    have: (bool, bool),
    version: Arc<Mutex<Option<String>>>,
    logo: egui::TextureHandle,
}

/// Links på udklipsholderen. `only`: kun når der ikke står andet.
fn clipboard_links(only: bool) -> Option<String> {
    let text = arboard::Clipboard::new().ok()?.get_text().ok()?;
    let plain = text.split_whitespace().all(engine::is_link);
    Some(engine::links_in(&text).join(" ")).filter(|t| !t.is_empty() && (plain || !only))
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        dialog::set_owner(cc);
        dark_title_bar(cc);
        let mut app = Self::make(&cc.egui_ctx);
        // VideoHunter.exe "https://..." finder videoen med det samme.
        if let Some(link) = std::env::args().nth(1).filter(|a| engine::is_link(a)) {
            app.last_clip = clipboard_links(true).unwrap_or_default();
            app.url = link;
            app.find(&cc.egui_ctx, false);
        } else if link::waiting() {
            // Åbnet af browserknappen: så er det dens link, der gælder, og ikke et gammelt, der er kopieret.
            app.last_clip = clipboard_links(true).unwrap_or_default();
        }
        // Ryd op efter sidste opdatering, og se, om der er kommet en ny.
        let (state, ctx, auto) = (app.renew.clone(), cc.egui_ctx.clone(), app.settings.auto_update && !renew::is_dev_build());
        if auto {
            *state.lock().unwrap() = Renew::Checking;
        }
        thread::spawn(move || {
            // Den gamle udgave kan være et øjeblik om at lukke.
            for _ in 0..3 {
                if renew::tidy(&renew::own_exe()) {
                    break;
                }
                thread::sleep(Duration::from_secs(2));
            }
            if auto {
                renew_self(&state, &ctx);
            }
        });
        // Links fra browserknappen. Er to vinduer åbne, tager det første imod dem.
        let (incoming, old, ctx) = (app.incoming.clone(), app.old_button.clone(), cc.egui_ctx.clone());
        thread::spawn(move || {
            link::refresh();
            let _mine = loop {
                match link::claim() {
                    Some(f) => break f,
                    None => thread::sleep(Duration::from_secs(2)),
                }
            };
            loop {
                if old.swap(link::is_old(), Ordering::Relaxed) != old.load(Ordering::Relaxed) {
                    ctx.request_repaint();
                }
                let links = link::collect();
                if !links.is_empty() {
                    // Det, der kommer af sig selv, må ikke forstyrre.
                    let pressed = links.iter().any(|l| !l.auto);
                    incoming.lock().unwrap().extend(links);
                    if pressed {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                    ctx.request_repaint();
                }
                thread::sleep(Duration::from_millis(400));
            }
        });
        app
    }

    fn make(ctx: &egui::Context) -> Self {
        setup_style(ctx);
        thread::spawn(sniff::tidy);
        let queue = Queue::default();
        let history = History::load();
        // Én arbejder: der hentes én video ad gangen, og resten venter i kø.
        let (q, h, redraw) = (queue.clone(), history.clone(), ctx.clone());
        thread::spawn(move || worker(q, h, redraw));
        let wall = Wall::default();
        for _ in 0..3 {
            let (w, redraw) = (wall.clone(), ctx.clone());
            thread::spawn(move || painter(w, redraw));
        }
        let version = Arc::new(Mutex::new(None));
        let (v, redraw) = (version.clone(), ctx.clone());
        thread::spawn(move || {
            *v.lock().unwrap() = engine::ytdlp().and_then(|e| engine::version(&e));
            redraw.request_repaint();
        });
        Self {
            page: Page::Fetch,
            settings: Settings::load(),
            url: String::new(),
            last_clip: String::new(),
            focused: false,
            message: None,
            search: None,
            looked: String::new(),
            incoming: Arc::default(),
            old_button: Arc::default(),
            auto: None,
            history,
            update: Arc::new(Mutex::new(Update::Idle)),
            renew: Arc::new(Mutex::new(Renew::Idle)),
            button_ready: link::is_set_up(),
            button_error: None,
            choices: Vec::new(),
            duplicates: 0,
            filter: String::new(),
            wall,
            preview: None,
            jobs: Vec::new(),
            queue,
            have: (engine::ytdlp().is_some(), engine::ffmpeg().is_some()),
            version,
            logo: ctx.load_texture("logo", egui::ColorImage::from_rgba_unmultiplied([128, 128], &icon::icon_rgba(128)), egui::TextureOptions::LINEAR),
        }
    }

    fn paste(&mut self, by_button: bool) {
        self.pasted(clipboard_links(!by_button), by_button);
    }

    /// Linket bliver kun sat ind i feltet. Der søges først, når brugeren trykker på knappen.
    fn pasted(&mut self, links: Option<String>, by_button: bool) {
        match links {
            Some(link) if by_button || link != self.last_clip => {
                self.last_clip = link.clone();
                self.url = link;
                self.message = None;
            }
            None if by_button => self.message = Some(("There’s no link on the clipboard. Copy the address in your browser first.".into(), WARN)),
            _ => {}
        }
    }

    /// `shown`: åbner siden i et browservindue, hvor brugeren selv starter videoen.
    fn find(&mut self, ctx: &egui::Context, shown: bool) {
        if self.search.is_some() {
            return;
        }
        let links = engine::links_in(&self.url);
        if links.is_empty() {
            self.message = Some(("Paste a link that starts with http:// or https://".into(), WARN));
            return;
        }
        self.choices.clear();
        self.duplicates = 0;
        self.search_for(ctx, links, shown);
    }

    /// Søger på ét link ad gangen og lægger det, der findes, til listen.
    fn search_for(&mut self, ctx: &egui::Context, links: Vec<String>, shown: bool) {
        self.message = None;
        self.filter.clear();
        self.looked = if links.len() == 1 { links[0].clone() } else { String::new() };
        self.search = Some(Self::start(ctx, links, shown, |url, shown, stop, watch| {
            if shown { engine::browse(url, stop, watch, true) } else { engine::lookup(url, stop, watch) }
        }));
    }

    fn start(ctx: &egui::Context, links: Vec<String>, shown: bool, look: fn(&str, bool, &Stop, &Watch) -> Result<Option<Lookup>, String>) -> Search {
        let s = Search { links: links.len(), at: Arc::default(), failed: vec![], watch: Arc::default(), begun: Instant::now(), shown, front: false, stop: Stop::default(), answers: Arc::default() };
        let (stop, answers, watch, at, ctx) = (s.stop.clone(), s.answers.clone(), s.watch.clone(), s.at.clone(), ctx.clone());
        thread::spawn(move || {
            for (i, url) in links.into_iter().enumerate() {
                at.store(i, Ordering::Relaxed);
                let r = look(&url, shown, &stop, &watch);
                answers.lock().unwrap().replies.push((url, r));
                ctx.request_repaint();
                if stop.stopped() {
                    break;
                }
            }
            answers.lock().unwrap().done = true;
            ctx.request_repaint();
        });
        s
    }

    /// Viser svarene, efterhånden som de kommer. Der hentes intet, før brugeren vælger.
    fn found(&mut self, ctx: &egui::Context) {
        self.seen(ctx);
        if self.search.is_none() {
            let links = self.arrived(false);
            if !links.is_empty() {
                self.page = Page::Fetch;
                self.url = links.join(" ");
                self.search_for(ctx, links, false);
                self.search.as_mut().unwrap().front = true;
            }
        }
        let Some(s) = &mut self.search else { return };
        let (replies, done) = {
            let mut a = s.answers.lock().unwrap();
            (std::mem::take(&mut a.replies), a.done)
        };
        let front = s.front;
        let mut fresh = Vec::new();
        for (page, r) in replies {
            match r {
                Ok(Some(l)) => fresh.push((page, l)),
                Ok(None) => {}
                Err(e) => s.failed.push((page, e)),
            }
        }
        if done {
            let s = self.search.take().unwrap();
            self.message = match (s.links, s.failed.len()) {
                (_, 0) => None,
                (1, _) => Some((s.failed[0].1.clone(), BAD)),
                (all, n) => {
                    let host = |u: &str| u.split('/').nth(2).unwrap_or(u).to_string();
                    let hosts: Vec<String> = s.failed.iter().take(3).map(|f| host(&f.0)).collect();
                    let more = if n > 3 { " and more" } else { "" };
                    Some((format!("{n} of {all} links gave no video: {}{more}", hosts.join(", ")), if n == all { BAD } else { WARN }))
                }
            };
        }
        for (page, l) in fresh {
            self.put(page, l, front, false);
        }
    }

    /// De links, der er kommet fra browseren, hver kun én gang.
    fn arrived(&self, auto: bool) -> Vec<String> {
        let mut all = self.incoming.lock().unwrap();
        let (mine, rest) = std::mem::take(&mut *all).into_iter().partition(|l| l.auto == auto);
        *all = rest;
        let mine: Vec<link::Sent> = mine;
        engine::links_in(&mine.into_iter().map(|l| l.url).collect::<Vec<_>>().join(" "))
    }

    /// Lægger de videoer, der bliver set i browseren, øverst i listen, uden at røre ved resten.
    fn seen(&mut self, ctx: &egui::Context) {
        if let Some(s) = &self.auto {
            let (replies, done) = {
                let mut a = s.answers.lock().unwrap();
                (std::mem::take(&mut a.replies), a.done)
            };
            if done {
                self.auto = None;
            }
            for (page, r) in replies {
                // Kan den ikke findes, siges der ikke noget: man har jo ikke bedt om den.
                if let Ok(Some(l)) = r {
                    self.put(page, l, true, true);
                }
            }
        }
        if self.auto.is_some() || self.incoming.lock().unwrap().iter().all(|l| !l.auto) {
            return;
        }
        let mut links = self.arrived(true);
        if !self.settings.button_auto || !self.have.0 {
            return;
        }
        // Er den der allerede, rykker den bare op.
        links.retain(|l| {
            let known = self.choices.iter().any(|c| &c.page == l);
            if known {
                self.arrange(|all| all.sort_by_key(|c| &c.page != l));
            }
            !known
        });
        links.drain(..links.len().saturating_sub(20));
        if !links.is_empty() {
            self.auto = Some(Self::start(ctx, links, false, |url, _, stop, _| engine::glance(url, stop)));
        }
    }

    /// Flytter om på listen. Den video, der vises i preview, bliver ved med at være den samme.
    fn arrange(&mut self, change: impl FnOnce(&mut Vec<Choice>)) {
        let open = self.preview.as_ref().map(|p| self.choices[p.at].found.target.clone());
        change(&mut self.choices);
        if let (Some(p), Some(t)) = (&mut self.preview, open) {
            p.at = self.choices.iter().position(|c| c.found.target == t).unwrap_or(usize::MAX);
        }
    }

    /// `front`: øverst i listen. `auto`: ingen har bedt om den, så den er ikke valgt på forhånd.
    fn put(&mut self, page: String, l: Lookup, front: bool, auto: bool) {
        // Er der kun én på siden, er den valgt på forhånd; ellers vælger man selv.
        let only = l.videos.len() == 1 && !auto;
        if !auto {
            self.duplicates += l.duplicates;
        }
        let mut fresh = Vec::new();
        for found in l.videos {
            if self.choices.iter().chain(&fresh).any(|c| c.found.target == found.target) {
                continue;
            }
            let (thumb, short) = (Thumb::default(), Arc::default());
            let pic = Pic { found: found.clone(), page: page.clone(), data: thumb.data.clone(), short: Arc::clone(&short), begun: Arc::default() };
            fresh.push(Choice { found, page: page.clone(), on: only, thumb, short, pic, auto, job: None });
        }
        self.arrange(|all| {
            if front {
                all.splice(0..0, fresh);
            } else {
                all.extend(fresh);
            }
            // Listen skal ikke vokse hele dagen: de ældste, som ingen har rørt, går ud.
            while auto && all.len() > 200 {
                let Some(i) = all.iter().rposition(|c| c.auto && !c.on && c.job.is_none()) else { break };
                all.remove(i);
            }
        });
    }

    /// De videoer i listen, hvis titel har alle ordene fra søgefeltet.
    fn shown(&self) -> Vec<usize> {
        let words: Vec<String> = self.filter.to_lowercase().split_whitespace().map(String::from).collect();
        let fits = |c: &Choice| words.is_empty() || { let t = c.found.title.to_lowercase(); words.iter().all(|w| t.contains(w)) };
        (0..self.choices.len()).filter(|i| fits(&self.choices[*i])).collect()
    }

    /// Sætter en af de fundne videoer i kø. Et klip påvirker ikke valget af hele videoen.
    fn enqueue(&mut self, at: usize, clip: Option<(f64, Option<f64>)>) {
        let want = Want { quality: self.settings.quality.clone(), clip, subs: self.settings.subs.clone(), louder: self.settings.louder };
        let c = &mut self.choices[at];
        if clip.is_none() {
            c.on = false;
        }
        // "4K" og "Best" kan give den samme fil, så kun en anden slags fil må hentes samtidig.
        let same = |j: &&Job| j.active() && j.target == c.found.target && j.want.end() == want.end();
        if let Some(j) = self.jobs.iter().find(same) {
            if clip.is_none() {
                c.job = Some(j.progress.clone());
            }
            return;
        }
        let part = clip.map(|(a, b)| format!(" ({}–{})", length_text(a), b.map_or("end".into(), length_text)));
        let job = Job {
            title: format!("{}{}", c.found.title, part.unwrap_or_default()),
            page: c.page.clone(),
            target: c.found.target.clone(),
            folder: self.settings.folder.clone(),
            want,
            thumb: c.thumb.clone(),
            pic: c.pic.clone(),
            tall: 0.0,
            progress: Arc::new(Mutex::new(Progress { state: State::Waiting, text: String::new(), part: 0.0 })),
            stop: Stop::default(),
        };
        if clip.is_none() {
            c.job = Some(job.progress.clone());
        }
        self.push(&job);
        self.jobs.insert(0, job);
    }

    /// Lukker listen, når der ikke er flere videoer at vælge. Linket bliver stående, så man kan hente
    /// den samme video igen som f.eks. MP3.
    fn close_if_done(&mut self) {
        if self.search.is_none() && self.choices.iter().all(Choice::taken) {
            self.choices.clear();
        }
    }

    /// En anden kvalitet er en anden fil: kun det, der er hentet i netop den, er taget.
    fn mark(&mut self) {
        let want = Want { quality: self.settings.quality.clone(), ..Default::default() };
        for c in &mut self.choices {
            let same = |j: &&Job| j.target == c.found.target && j.want.clip.is_none() && (j.want.quality == want.quality || j.active() && j.want.end() == want.end());
            c.job = self.jobs.iter().find(same).map(|j| j.progress.clone());
            c.on &= !c.taken();
        }
    }

    fn push(&self, j: &Job) {
        let w = Work { title: j.title.clone(), page: j.page.clone(), log: self.settings.history, target: j.target.clone(), folder: j.folder.clone(), want: j.want.clone(), progress: j.progress.clone(), stop: j.stop.clone() };
        self.queue.0.lock().unwrap().push_back(w);
        self.queue.1.notify_one();
    }

    // -------------------------------------------------------------- sider

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(24.0);
        ui.horizontal(|ui| {
            ui.add(egui::Image::new((self.logo.id(), Vec2::splat(32.0))));
            ui.label(RichText::new("VideoHunter").font(black(19.0)));
        });
        ui.add_space(24.0);
        ui.spacing_mut().item_spacing.y = 4.0;
        let busy = self.jobs.iter().filter(|j| j.active()).count();
        for (page, icon, label, n) in [(Page::Fetch, "↓", "Download", busy), (Page::History, "↺", "History", 0), (Page::Settings, "⚙", "Settings", 0)] {
            if nav_item(ui, icon, label, n, self.page == page) {
                self.page = page;
            }
        }
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.add_space(18.0);
            let ok = self.have == (true, true);
            let version = concat!("Version ", env!("CARGO_PKG_VERSION"));
            badge(ui, if ok { version } else { "Missing a tool" }, ok);
            let ready = matches!(&*self.renew.lock().unwrap(), Renew::Ready(_));
            if ready {
                ui.add_space(8.0);
                if ui.add_enabled(!self.working(), plain_button("Restart to update", 36.0)).on_hover_text("A new version of VideoHunter is installed. It is used the next time you open it.").on_disabled_hover_text(WAIT).clicked() {
                    self.restart(ui.ctx());
                }
            }
        });
    }

    fn fetch_page(&mut self, ui: &mut egui::Ui) {
        page_title(ui, "Download videos", "Paste one or more links, find the videos, and pick the ones you want.");
        let ctx = ui.ctx().clone();
        let searching = self.search.is_some();
        // Søgefeltet til listen er kun i vejen, når der er få videoer.
        let (many, mut placed) = (self.choices.len() > 4, false);
        if many && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F)) {
            ui.memory_mut(|m| m.request_focus(egui::Id::unique("filter")));
        }
        card(ui, |ui| {
            let field_id = egui::Id::unique("link");
            let edge = if ui.memory(|m| m.has_focus(field_id)) { ACCENT } else { BORDER };
            ui.horizontal(|ui| {
                let field_w = ui.available_width() - 150.0 - 24.0;
                egui::Frame::NONE.fill(BG).stroke(Stroke::new(1.0, edge)).corner_radius(12).inner_margin(Margin { left: 16, right: 6, top: 6, bottom: 6 }).show(ui, |ui| {
                ui.set_width(field_w);
                ui.horizontal(|ui| {
                    ui.set_min_height(36.0);
                    let clear = !searching && !self.url.is_empty();
                    let field = egui::TextEdit::singleline(&mut self.url)
                        .id(field_id)
                        .hint_text("Paste one or more links…")
                        .frame(egui::Frame::NONE)
                        .font(FontId::proportional(15.5))
                        .align(egui::Align2::LEFT_CENTER)
                        .min_size(Vec2::new(0.0, 36.0))
                        .desired_width(ui.available_width() - if clear { 124.0 } else { 92.0 });
                    let r = ui.add_enabled(!searching, field);
                    if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        self.find(&ctx, false);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add_enabled(!searching, plain_button("Paste", 36.0)).clicked() {
                            self.paste(true);
                        }
                        if clear && round_cross(ui).on_hover_text("Remove the link").clicked() {
                            self.url.clear();
                            self.message = None;
                            ui.memory_mut(|m| m.request_focus(field_id));
                        }
                    });
                });
            });
                if searching {
                    if ui.add(plain_button("Stop", 48.0).min_size(Vec2::new(140.0, 48.0))).clicked()
                        && let Some(s) = &self.search
                    {
                        let stop = s.stop.clone();
                        thread::spawn(move || stop.stop());
                    }
                } else if pink_button(ui, "Find videos", Vec2::new(140.0, 48.0), self.have.0) {
                    self.find(&ctx, false);
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                self.quality_bar(ui, false);
                self.quality_bar(ui, true);
                if many && ui.available_width() >= 150.0 {
                    self.filter_field(ui);
                    placed = true;
                }
            });
            if many && !placed {
                self.filter_field(ui);
            }
            if let Some(s) = &self.search {
                ui.add_space(4.0);
                let done = s.watch.finish.load(Ordering::Relaxed);
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(18.0).color(ACCENT));
                    if s.shown && !done {
                        let found = match s.watch.found.load(Ordering::Relaxed) {
                            n if engine::has_comments(&self.looked) => format!("Log in, then scroll through the comments. Videos found so far: {n}"),
                            0 => "Start the video in the browser window. Log in first if you need to.".into(),
                            1 => "1 video found so far.".into(),
                            n => format!("{n} videos found so far."),
                        };
                        ui.label(RichText::new(found).color(DIM));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add(plain_button("Show videos", 34.0)).clicked() {
                                s.watch.finish.store(true, Ordering::Relaxed);
                            }
                        });
                    } else {
                        let stage = s.watch.stage.lock().unwrap().clone();
                        let at = s.at.load(Ordering::Relaxed) + 1;
                        let text = if s.links > 1 { format!("Link {at} of {}  ·  {stage}", s.links) } else { stage };
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            // Uret viser, at der stadig arbejdes, når et trin tager tid.
                            let passed = s.begun.elapsed().as_secs();
                            if passed >= 3 {
                                ui.label(RichText::new(length_text(passed as f64)).size(13.0).color(DIM));
                            }
                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| ui.add(egui::Label::new(RichText::new(text).color(DIM)).truncate()));
                        });
                    }
                });
            } else if self.message.is_some() || !self.choices.is_empty() {
                let mut open = false;
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    // Kun når der lige er søgt på netop det link, der står i feltet.
                    let again = !self.looked.is_empty() && engine::links_in(&self.url) == [self.looked.as_str()] && sniff::browser().is_some();
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if again {
                            open = ui.add(plain_button("Open in browser", 34.0)).on_hover_text("Opens the page in a separate browser window. Log in or start the video there, and VideoHunter picks it up.").clicked();
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let (text, color) = match &self.message {
                                Some((t, c)) => (t.clone(), *c),
                                None if again && engine::has_comments(&self.looked) => ("Videos in the comments? X only shows them when you log in.".into(), DIM),
                                None if again => ("Not the video you wanted? Start it yourself in a browser window.".into(), DIM),
                                None => return,
                            };
                            ui.add(egui::Label::new(RichText::new(text).color(color)).wrap());
                        });
                    });
                });
                if open {
                    self.find(&ctx, true);
                }
            }
        });
        if self.settings.button_auto && self.button_ready {
            let old = self.old_button.load(Ordering::Relaxed);
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.set_min_height(18.0);
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), egui::Sense::hover());
                if self.auto.is_some() {
                    egui::Spinner::new().size(14.0).color(ACCENT).paint_at(ui, rect);
                } else {
                    ui.painter().circle_filled(rect.center(), 4.0, if old { WARN } else { GOOD });
                }
                let text = if old { OLD_BUTTON } else if self.auto.is_some() { "Adding a video you watched in the browser…" } else { "Automatic: the videos you watch in the browser show up here, newest first." };
                ui.add(egui::Label::new(RichText::new(text).size(13.0).color(if old { WARN } else { DIM })).wrap());
            });
            ui.add_space(8.0);
        } else {
            ui.add_space(18.0);
        }
        let mut wanted = VecDeque::new();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            if !self.choices.is_empty() {
                self.choice_list(ui, &mut wanted);
                ui.add_space(22.0);
            }
            self.job_list(ui, &mut wanted);
            ui.add_space(20.0);
        });
        let some = !wanted.is_empty();
        *self.wall.0.lock().unwrap() = wanted;
        if some {
            self.wall.1.notify_all();
        }
    }

    /// Valgene for video eller for kun lyd.
    fn quality_bar(&mut self, ui: &mut egui::Ui, audio: bool) {
        let items = engine::QUALITIES.into_iter().filter(|q| engine::is_audio(q.0) == audio).map(|q| (q.0, q.1));
        if let Some(key) = choose(ui, audio.then_some(("♪", "Audio only")), items, &self.settings.quality) {
            self.settings.quality = key.into();
            self.settings.save();
            self.mark();
        }
    }

    /// Feltet, der søger i titlerne på de videoer, der er fundet.
    fn filter_field(&mut self, ui: &mut egui::Ui) {
        let id = egui::Id::unique("filter");
        let edge = if ui.memory(|m| m.has_focus(id)) { ACCENT } else { BORDER };
        egui::Frame::NONE.fill(BG).stroke(Stroke::new(1.0, edge)).corner_radius(11).inner_margin(Margin { left: 12, right: 4, top: 4, bottom: 4 }).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let clear = !self.filter.is_empty();
                let field = egui::TextEdit::singleline(&mut self.filter)
                    .id(id)
                    .hint_text("Search titles…")
                    .frame(egui::Frame::NONE)
                    .font(FontId::proportional(14.0))
                    .align(egui::Align2::LEFT_CENTER)
                    .min_size(Vec2::new(0.0, 32.0))
                    .desired_width(ui.available_width() - if clear { 36.0 } else { 0.0 });
                ui.add(field);
                if clear && ui.add(plain_button("×", 32.0).min_size(Vec2::splat(32.0))).on_hover_text("Show all videos").clicked() {
                    self.filter.clear();
                }
            });
        });
    }

    fn choice_list(&mut self, ui: &mut egui::Ui, wanted: &mut VecDeque<Pic>) {
        let (mut go, mut close, mut show, mut one) = (false, false, None, None);
        let count = self.choices.len();
        let shown = self.shown();
        let chosen = self.choices.iter().filter(|c| c.on).count();
        // "Select all" gælder kun dem, der kan ses.
        let picked = shown.iter().filter(|i| self.choices[**i].on).count();
        let free = shown.iter().filter(|i| !self.choices[**i].taken()).count();
        ui.horizontal(|ui| {
            ui.set_min_height(44.0);
            ui.vertical(|ui| {
                // Plads til knapperne; i et smalt vindue brydes teksten over to linjer.
                ui.set_max_width(ui.available_width() - if count > 1 { 370.0 } else { 260.0 });
                ui.spacing_mut().item_spacing.y = 2.0;
                let title = match count {
                    _ if shown.len() < count => format!("{} of {count} videos", shown.len()),
                    1 => "1 video found".into(),
                    _ => format!("{count} videos found"),
                };
                ui.label(RichText::new(title).font(semi(18.0)));
                let mut hint = "Click a picture to watch the video.".to_string();
                match self.duplicates {
                    _ if shown.is_empty() => hint = "No title has all of those words.".into(),
                    _ if chosen > picked => hint = format!("{} of the selected videos are hidden by your search.", chosen - picked),
                    0 => {}
                    1 => hint += " 1 duplicate was removed.",
                    n => hint += &format!(" {n} duplicates were removed."),
                }
                ui.label(RichText::new(hint).size(13.0).color(DIM));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = match chosen {
                    0 => "Download selected".into(),
                    1 => "Download 1 video".into(),
                    n => format!("Download {n} videos"),
                };
                go = pink_button(ui, &label, Vec2::new(142.0, 38.0), chosen > 0);
                close = ui.add(plain_button("Close list", 38.0)).clicked();
                if free > 1 && ui.add(plain_button(if picked == free { "Select none" } else { "Select all" }, 38.0)).clicked() {
                    for &i in &shown {
                        let c = &mut self.choices[i];
                        c.on = picked != free && !c.taken();
                    }
                }
            });
        });
        ui.add_space(6.0);

        // Så mange fliser, som der er plads til, og alle lige brede.
        let gap = 14.0;
        let room = ui.available_width() - 6.0;
        let columns = ((room + gap) / (230.0 + gap)).floor().max(1.0);
        let wide = (room - gap * (columns - 1.0)) / columns;
        let picture_h = (wide * 9.0 / 16.0).round();
        ui.spacing_mut().item_spacing = Vec2::splat(gap);
        for tiles in shown.chunks(columns as usize) {
            let place = egui::Rect::from_min_size(ui.cursor().min, Vec2::new(room, picture_h + 50.0));
            // Billederne lige uden for vinduet hentes også, så de er klar, når der rulles.
            if place.expand(400.0).intersects(ui.clip_rect()) {
                wanted.extend(tiles.iter().map(|i| &self.choices[*i].pic).filter(|p| !p.begun.load(Ordering::Relaxed)).cloned());
            }
            if !ui.is_rect_visible(place) {
                ui.allocate_exact_size(place.size(), egui::Sense::hover());
                continue;
            }
            ui.horizontal(|ui| {
                for &i in tiles {
                    let c = &mut self.choices[i];
                    let (rect, tile) = ui.allocate_exact_size(Vec2::new(wide, picture_h + 50.0), egui::Sense::click());
                    let short = *c.short.lock().unwrap();
                    let about = match (short, c.found.duration) {
                        (Some(s), Some(all)) => format!("{}\n\nThe site only gives out {} of {}. If you have bought the video, press \"Open in browser\", log in, and play it there.", c.found.title, length_text(s), length_text(all)),
                        _ => c.found.title.clone(),
                    };
                    let tile = tile.on_hover_text(&about);
                    let image = egui::Rect::from_min_size(rect.min, Vec2::new(wide, picture_h));
                    let progress = c.progress();
                    let part = c.job.as_ref().zip(progress.as_ref()).map_or(0.0, |(j, p)| glide(ui.ctx(), j, p.part));
                    let taken = c.taken();
                    let mark = egui::pos2(image.right() - 22.0, image.top() + 22.0);
                    let id = ui.scope_id().with(("flise", i));
                    let look = ui.interact(image, id.with("se"), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                    let look = if short.is_some() { look.on_hover_text(&about) } else { look };
                    let check = ui.interact(egui::Rect::from_center_size(mark, Vec2::splat(36.0)), id.with("valg"), egui::Sense::click());
                    let check = check.on_hover_cursor(egui::CursorIcon::PointingHand);

                    ui.painter().rect_filled(rect, 14.0, if tile.hovered() || look.hovered() || check.hovered() { BTN } else { CARD });
                    let top = CornerRadius { nw: 14, ne: 14, sw: 0, se: 0 };
                    picture(ui, &mut c.thumb, image, top, if taken { Color32::from_gray(120) } else { Color32::WHITE });
                    ui.painter().rect_stroke(rect, 14.0, Stroke::new(if c.on { 1.5 } else { 1.0 }, if c.on { ACCENT } else { BORDER }), egui::StrokeKind::Inside);
                    play_mark(ui, image.center(), 21.0, look.hovered());
                    if !taken {
                        tick(ui, mark, c.on, check.hovered());
                    }
                    let length = short.map(|s| format!("Preview only  ·  {}", length_text(s))).or(c.found.duration.map(length_text));
                    let info: Vec<String> = length.into_iter().chain(c.found.height.map(|h| format!("{h}p"))).collect();
                    if !info.is_empty() {
                        let g = ui.painter().layout_no_wrap(info.join("  ·  "), semi(12.0), if short.is_some() { WARN } else { Color32::WHITE });
                        let chip = egui::Rect::from_min_size(image.right_bottom() - g.size() - Vec2::new(22.0, 14.0), g.size() + Vec2::new(14.0, 6.0));
                        ui.painter().rect_filled(chip, 6.0, Color32::from_black_alpha(190));
                        ui.painter().galley(chip.center() - g.size() / 2.0, g, Color32::WHITE);
                    }
                    // Nederst til højre: hentknappen, eller hvordan det går.
                    let place = egui::Rect::from_min_size(egui::pos2(rect.right() - 74.0, image.bottom() + 9.0), Vec2::new(64.0, 32.0));
                    if let Some(p) = progress.filter(|_| taken) {
                        let (text, color) = match p.state {
                            State::Done { .. } => ("✓ Saved".to_string(), GOOD),
                            State::Working => (format!("{:.0}%", part * 100.0), ACCENT_HOVER),
                            _ => ("Waiting".into(), DIM),
                        };
                        ui.painter().text(place.right_center() - Vec2::new(4.0, 0.0), egui::Align2::RIGHT_CENTER, text, semi(13.0), color);
                        if p.state == State::Working {
                            let line = egui::Rect::from_min_max(image.left_bottom() - Vec2::new(-1.0, 4.0), image.right_bottom() - Vec2::new(1.0, 0.0));
                            ui.painter().rect_filled(line, 0.0, BTN_HOVER);
                            fill(ui, line.with_max_x(line.left() + line.width() * part), 0.0);
                        }
                    } else {
                        let b = ui.interact(place, id.with("hent"), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                        ui.painter().rect_filled(place, 9.0, if b.hovered() { ACCENT } else { PINK_DARK });
                        ui.painter().text(place.center(), egui::Align2::CENTER_CENTER, "Save", semi(13.5), if b.hovered() { ON_ACCENT } else { ACCENT_HOVER });
                        if b.clicked() {
                            one = Some(i);
                        }
                    }
                    text_line(ui, image.left_bottom() + Vec2::new(14.0, 15.0), wide - 100.0, &c.found.title, semi(14.0), if taken { DIM } else { FG });
                    if look.clicked() {
                        show = Some(i);
                    } else if !taken && (check.clicked() || tile.clicked()) {
                        c.on = !c.on;
                    }
                }
            });
        }
        if let Some(i) = show {
            self.preview = Some(Preview::new(ui.ctx(), i, &self.choices[i].found, self.settings.sound));
        }
        if let Some(i) = one {
            self.enqueue(i, None);
            self.close_if_done();
        } else if go {
            (0..count).filter(|i| self.choices[*i].on).collect::<Vec<_>>().into_iter().for_each(|i| self.enqueue(i, None));
            self.close_if_done();
        } else if close {
            self.choices.clear();
        }
    }

    fn preview_window(&mut self, ctx: &egui::Context) {
        let Some(mut p) = self.preview.take() else { return };
        let Some(c) = self.choices.get(p.at) else { return p.halt() };
        // Forrige og næste følger det, søgefeltet viser.
        let order = self.shown();
        let (count, spot) = (order.len(), order.iter().position(|i| *i == p.at).unwrap_or(0));
        let (pos, length, ended, error, silent) = {
            let mut s = p.screen.lock().unwrap();
            if let Some(f) = s.frame.take() {
                let img = egui::ColorImage::from_rgba_unmultiplied([engine::VIEW.0, engine::VIEW.1], &f);
                match &mut p.tex {
                    Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                    None => p.tex = Some(ctx.load_texture("preview", img, egui::TextureOptions::LINEAR)),
                }
                s.error = None;
            }
            (s.pos, s.length, s.ended, s.error.clone(), s.silent)
        };
        let mut act = Do::Nothing;
        let frame = egui::Frame::NONE.fill(CARD).stroke(Stroke::new(1.0, BORDER)).corner_radius(18).inner_margin(Margin::same(18));
        let modal = egui::Modal::new(egui::Id::unique("preview")).backdrop_color(Color32::from_black_alpha(200)).frame(frame).show(ctx, |ui| {
            let size = Vec2::new(engine::VIEW.0 as f32, engine::VIEW.1 as f32);
            // Plads til titel og knapper, også i et lavt vindue.
            let size = size * ((ui.ctx().content_rect().height() - 236.0) / size.y).clamp(0.5, 1.0);
            ui.set_width(size.x.max(560.0));
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if count > 1 {
                        ui.label(RichText::new(format!("{} of {count}", spot + 1)).size(13.0).color(DIM));
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(&c.found.title).font(semi(16.0))).truncate());
                    });
                });
            });
            let running = !p.paused.load(Ordering::Relaxed) && !ended;
            let mut toggle = false;
            ui.vertical_centered(|ui| {
                let (rect, r) = ui.allocate_exact_size(size, egui::Sense::click());
                ui.painter().rect_filled(rect, 9.0, Color32::BLACK);
                if let Some(t) = &p.tex {
                    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                    ui.painter().add(egui::epaint::RectShape::filled(rect, 9.0, Color32::WHITE).with_texture(t.id(), uv));
                }
                if let Some(e) = &error {
                    let g = ui.painter().layout(e.clone(), FontId::proportional(14.5), WARN, size.x - 80.0);
                    ui.painter().galley(rect.center() - g.size() / 2.0, g, WARN);
                } else if p.tex.is_none() {
                    egui::Spinner::new().size(30.0).color(ACCENT).paint_at(ui, egui::Rect::from_center_size(rect.center(), Vec2::splat(30.0)));
                } else if !running {
                    play_mark(ui, rect.center(), 30.0, r.hovered());
                }
                toggle = r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
            });
            let mut seek = None;
            ui.horizontal(|ui| {
                let on = p.tex.is_some() && error.is_none();
                let label = if running { "Pause" } else if ended { "Replay" } else { "Play" };
                toggle |= ui.add_enabled(on, plain_button(label, 32.0).min_size(Vec2::new(78.0, 32.0))).clicked();
                let sound = p.sound.load(Ordering::Relaxed) && !silent;
                let label = if silent { "No sound" } else if sound { "🔊  Sound on" } else { "🔇  Sound off" };
                if ui.add_enabled(on && !silent, plain_button(label, 32.0).min_size(Vec2::new(112.0, 32.0))).clicked() {
                    p.sound.store(!sound, Ordering::Relaxed);
                    self.settings.sound = !sound;
                    self.settings.save();
                }
                let total = length.unwrap_or(0.0);
                let cut = (total > 0.0 && p.cut != (None, None)).then(|| ((p.cut.0.unwrap_or(0.0) / total) as f32, p.cut.1.map_or(1.0, |b| (b / total) as f32)));
                let t = p.drag.unwrap_or(pos).min(total);
                let time = if total > 0.0 { format!("{} / {}", length_text(t), length_text(total)) } else { length_text(pos) };
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(time).monospace().color(DIM));
                    let (r, at) = seek_bar(ui, if total > 0.0 { (t / total) as f32 } else { 0.0 }, on && total > 0.0, cut);
                    if r.is_pointer_button_down_on() {
                        p.drag = at.map(|a| f64::from(a) * total).or(p.drag);
                    } else if let Some(d) = p.drag.take() {
                        // Sluppet, også hvis det skete uden for vinduet.
                        seek = Some(d);
                    } else if r.clicked() {
                        seek = at.map(|a| f64::from(a) * total);
                    }
                });
                if toggle && on {
                    if ended {
                        p.paused.store(false, Ordering::Relaxed);
                        seek = Some(0.0);
                    } else {
                        p.paused.store(running, Ordering::Relaxed);
                    }
                }
            });
            if let Some(t) = seek {
                // Helt ude ved slutningen er der ikke flere billeder at vise.
                p.start(ui.ctx(), &c.found, t.min((length.unwrap_or(t) - 0.5).max(0.0)));
            }
            let clip = (p.cut != (None, None)).then(|| (p.cut.0.unwrap_or(0.0), p.cut.1));
            let fits = clip.is_none_or(|(a, b)| b.or(length).is_none_or(|b| b >= a + 1.0));
            ui.horizontal(|ui| {
                let on = p.tex.is_some() && error.is_none();
                for (label, hint, end) in [("Start here", "The clip starts at this point.", false), ("End here", "The clip ends at this point.", true)] {
                    if ui.add_enabled(on, plain_button(label, 32.0)).on_hover_text(hint).clicked() {
                        let at = Some((pos * 10.0).round() / 10.0);
                        if end { p.cut.1 = at } else { p.cut.0 = at }
                        p.added = false;
                    }
                }
                if clip.is_some() && ui.add(plain_button("Clear", 32.0)).clicked() {
                    p.cut = (None, None);
                }
                let (text, color) = match clip {
                    _ if p.added => ("✓ The clip was added to your downloads.".into(), GOOD),
                    None => ("Only want a part? Mark where it starts and ends.".into(), DIM),
                    Some(_) if !fits => ("The clip has to end after it starts.".into(), WARN),
                    Some((a, b)) => (format!("Clip: {} – {}", length_text(a), b.map_or("the end".into(), length_text)), FG),
                };
                ui.add(egui::Label::new(RichText::new(text).size(13.0).color(color)).truncate());
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if count > 1 {
                    if ui.add_enabled(spot > 0, plain_button("‹  Previous", 38.0)).clicked() {
                        act = Do::Show(order[spot - 1]);
                    }
                    if ui.add_enabled(spot + 1 < count, plain_button("Next  ›", 38.0)).clicked() {
                        act = Do::Show(order[spot + 1]);
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let label = if clip.is_some() { "Download clip" } else if c.taken() { "Added" } else { "Download this" };
                    if pink_button(ui, label, Vec2::new(134.0, 38.0), if clip.is_some() { fits } else { !c.taken() }) {
                        act = Do::Fetch(clip);
                    }
                    if ui.add(plain_button("Close", 38.0)).clicked() {
                        act = Do::Close;
                    }
                });
            });
        });
        if matches!(act, Do::Nothing) && modal.should_close() {
            act = Do::Close;
        }
        match act {
            Do::Nothing => self.preview = Some(p),
            Do::Close => p.halt(),
            Do::Show(i) => {
                p.halt();
                self.preview = Some(Preview::new(ctx, i, &self.choices[i].found, self.settings.sound));
            }
            Do::Fetch(Some(clip)) => {
                self.enqueue(p.at, Some(clip));
                (p.cut, p.added) = ((None, None), true);
                self.preview = Some(p);
            }
            Do::Fetch(None) => {
                p.halt();
                self.enqueue(p.at, None);
                // Vis den næste, der ikke er taget, også forfra i listen.
                let next = order.iter().skip(spot + 1).chain(order.iter().take(spot)).copied().find(|i| !self.choices[*i].taken());
                self.preview = next.map(|i| Preview::new(ctx, i, &self.choices[i].found, self.settings.sound));
                self.close_if_done();
            }
        }
    }

    fn job_list(&mut self, ui: &mut egui::Ui, wanted: &mut VecDeque<Pic>) {
        if self.jobs.is_empty() {
            if self.choices.is_empty() {
                ui.add_space((ui.available_height() * 0.5 - 90.0).max(24.0));
                ui.vertical_centered(|ui| {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(76.0), egui::Sense::hover());
                    ui.painter().circle(rect.center(), 37.0, CARD, Stroke::new(1.0, BORDER));
                    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "↓", semi(30.0), ACCENT);
                    ui.add_space(8.0);
                    ui.label(RichText::new("Your downloads will show up here").font(semi(17.0)));
                    ui.label(RichText::new(format!("They are saved in {}", self.settings.folder.display())).color(DIM));
                });
            }
            return;
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new("Downloads").font(semi(18.0)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.jobs.iter().any(|j| !j.active()) && ui.add(plain_button("Clear finished", 32.0)).clicked() {
                    self.jobs.retain(Job::active);
                }
            });
        });
        let mut retry = None;
        let line = line_up(&self.queue);
        for (i, j) in self.jobs.iter_mut().enumerate() {
            // Det, der er rullet væk, skal kun fylde.
            let place = egui::Rect::from_min_size(ui.cursor().min, Vec2::new(ui.available_width(), j.tall));
            if j.tall > 0.0 && !ui.is_rect_visible(place) {
                ui.allocate_exact_size(place.size(), egui::Sense::hover());
                continue;
            }
            if !j.pic.begun.load(Ordering::Relaxed) {
                wanted.push_back(j.pic.clone());
            }
            let top = ui.cursor().top();
            let p = j.progress.lock().unwrap().clone();
            let part = glide(ui.ctx(), &j.progress, p.part);
            ui.push_id(i, |ui| {
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(Vec2::new(112.0, 63.0), egui::Sense::hover());
                        picture(ui, &mut j.thumb, rect, CornerRadius::same(9), Color32::WHITE);
                        ui.add_space(4.0);
                        let side = if matches!(p.state, State::Done { .. }) { 210.0 } else { 120.0 };
                        let w = ui.available_width() - side;
                        ui.allocate_ui(Vec2::new(w, 63.0), |ui| {
                            ui.vertical(|ui| {
                                ui.set_width(w);
                                ui.spacing_mut().item_spacing.y = 4.0;
                                ui.add_space(if p.state == State::Working { 2.0 } else { 9.0 });
                                ui.add(egui::Label::new(RichText::new(&j.title).font(semi(14.5))).truncate());
                                let (text, color) = match &p.state {
                                    State::Waiting => (place_text(line.iter().position(|p| Arc::ptr_eq(p, &j.progress))), DIM),
                                    State::Working => (p.text.replace("{}", &format!("{:.0}", part * 100.0)), DIM),
                                    State::Done { file, existed } => {
                                        let folder = file.parent().unwrap_or(Path::new("")).display();
                                        (if *existed { format!("Already in {folder}") } else { format!("✓ Saved in {folder}") }, GOOD)
                                    }
                                    State::Failed(e) => (e.clone(), BAD),
                                    State::Stopped => ("Stopped".into(), WARN),
                                };
                                if matches!(p.state, State::Failed(_)) {
                                    ui.label(RichText::new(text).size(13.0).color(color));
                                } else {
                                    ui.add(egui::Label::new(RichText::new(text).size(13.0).color(color)).truncate());
                                }
                                if p.state == State::Working {
                                    ui.add_space(2.0);
                                    bar(ui, part);
                                }
                            });
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| match &p.state {
                            State::Waiting | State::Working => {
                                if ui.add(plain_button("Stop", 36.0)).clicked() {
                                    j.progress.lock().unwrap().text = "Stopping…".into();
                                    let (stop, progress, waiting) = (j.stop.clone(), j.progress.clone(), p.state == State::Waiting);
                                    if waiting {
                                        progress.lock().unwrap().state = State::Stopped;
                                    }
                                    thread::spawn(move || stop.stop());
                                }
                            }
                            State::Done { file, .. } => {
                                if ui.add(plain_button("Show in folder", 36.0)).clicked() {
                                    let _ = Command::new("explorer").raw_arg(format!("/select,\"{}\"", file.display())).spawn();
                                }
                                if ui.add(plain_button("Play", 36.0)).clicked() {
                                    let _ = Command::new("explorer").arg(file).spawn();
                                }
                            }
                            State::Failed(_) | State::Stopped => {
                                if ui.add(plain_button("Try again", 36.0)).clicked() {
                                    retry = Some(i);
                                }
                            }
                        });
                    });
                });
            });
            j.tall = ui.min_rect().bottom() - top;
        }
        if let Some(i) = retry {
            let j = &mut self.jobs[i];
            j.stop = Stop::default();
            *j.progress.lock().unwrap() = Progress { state: State::Waiting, text: String::new(), part: 0.0 };
            self.push(&self.jobs[i]);
        }
    }

    fn settings_page(&mut self, ui: &mut egui::Ui) {
        page_title(ui, "Settings", "Changes are saved right away.");
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            card(ui, |ui| {
                ui.label(RichText::new("Save videos in").font(semi(16.0)));
                ui.add(egui::Label::new(RichText::new(self.settings.folder.display().to_string()).monospace().color(DIM)).truncate());
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.add(plain_button("Choose folder…", 36.0)).clicked()
                        && let Some(f) = dialog::file().set_directory(&self.settings.folder).pick_folder()
                    {
                        self.settings.folder = f;
                        self.settings.save();
                    }
                    if ui.add(plain_button("Open", 36.0)).clicked() {
                        let _ = Command::new("explorer").arg(&self.settings.folder).spawn();
                    }
                });
            });
            ui.add_space(14.0);
            card(ui, |ui| {
                ui.label(RichText::new("Subtitles").font(semi(16.0)));
                ui.label(RichText::new("Saved inside the video file, when the site has them.").size(13.0).color(DIM));
                ui.add_space(4.0);
                if let Some(key) = choose(ui, None, engine::SUBTITLES.into_iter().map(|s| (s.0, s.1)), &self.settings.subs) {
                    self.settings.subs = key.into();
                    self.settings.save();
                }
            });
            ui.add_space(14.0);
            card(ui, |ui| {
                ui.label(RichText::new("Sound").font(semi(16.0)));
                if switch(ui, &mut self.settings.louder, "Turn up the volume of quiet videos and music") {
                    self.settings.save();
                }
            });
            ui.add_space(14.0);
            self.button_card(ui);
            ui.add_space(14.0);
            card(ui, |ui| {
                ui.label(RichText::new("Behavior").font(semi(16.0)));
                if switch(ui, &mut self.settings.auto_paste, "Paste a copied link automatically when I switch to VideoHunter") {
                    self.settings.save();
                }
                if switch(ui, &mut self.settings.history, "Keep a history of what I download") {
                    self.settings.save();
                }
            });
            ui.add_space(14.0);
            card(ui, |ui| {
                ui.label(RichText::new("VideoHunter").font(semi(16.0)));
                if switch(ui, &mut self.settings.auto_update, "Install new versions automatically") {
                    self.settings.save();
                }
                self.renew_row(ui);
            });
            ui.add_space(14.0);
            card(ui, |ui| {
                ui.label(RichText::new("Tools").font(semi(16.0)));
                ui.label(RichText::new("VideoHunter uses yt-dlp to download and ffmpeg to join picture and sound.").size(13.0).color(DIM));
                ui.add_space(4.0);
                let v = self.version.lock().unwrap().clone();
                for (name, have, text) in [("yt-dlp", self.have.0, v.unwrap_or("found".into())), ("ffmpeg", self.have.1, "found".into())] {
                    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 26.0), egui::Sense::hover());
                    let (p, y) = (ui.painter(), rect.center().y);
                    p.circle_filled(egui::pos2(rect.left() + 5.0, y), 4.0, if have { GOOD } else { BAD });
                    p.text(egui::pos2(rect.left() + 20.0, y), egui::Align2::LEFT_CENTER, name, FontId::proportional(14.5), FG);
                    p.text(egui::pos2(rect.right(), y), egui::Align2::RIGHT_CENTER, if have { text } else { "missing".into() }, FontId::proportional(13.5), DIM);
                }
                ui.add_space(4.0);
                if self.have == (true, true) {
                    self.update_row(ui);
                    return;
                }
                let (why, cmd) = match self.have {
                    (false, _) => ("Install yt-dlp in PowerShell, then restart VideoHunter:", "winget install yt-dlp.yt-dlp"),
                    _ => ("Install ffmpeg in PowerShell, then restart VideoHunter:", "winget install Gyan.FFmpeg"),
                };
                ui.label(RichText::new(why).size(13.0).color(DIM));
                egui::Frame::NONE.fill(BG).stroke(Stroke::new(1.0, BORDER)).corner_radius(12).inner_margin(Margin { left: 14, right: 5, top: 5, bottom: 5 }).show(ui, |ui| {
                    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), egui::Sense::hover());
                    ui.painter().text(rect.left_center(), egui::Align2::LEFT_CENTER, cmd, FontId::monospace(13.0), FG);
                    let place = egui::Rect::from_min_max(egui::pos2(rect.right() - 74.0, rect.top()), rect.max);
                    if ui.put(place, plain_button("Copy", 32.0)).clicked() {
                        ui.ctx().copy_text(cmd.into());
                    }
                });
            });
        });
    }
}

impl App {
    /// Søger eller henter: så skal programmerne ikke skiftes ud imens.
    fn working(&self) -> bool {
        self.search.is_some() || self.auto.is_some() || self.jobs.iter().any(Job::active)
    }

    /// Åbner den nye udgave, og lukker denne.
    fn restart(&self, ctx: &egui::Context) {
        match Command::new(renew::own_exe()).spawn() {
            Ok(_) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Err(e) => *self.renew.lock().unwrap() = Renew::Failed(format!("The new version could not be opened: {e}")),
        }
    }

    fn renew_row(&mut self, ui: &mut egui::Ui) {
        let now = self.renew.lock().unwrap().clone();
        let (text, color) = match &now {
            Renew::Idle => (format!("You have version {}.", renew::VERSION), DIM),
            Renew::Checking => ("Looking for a new version…".into(), DIM),
            Renew::Newest => (format!("You have the newest version ({}).", renew::VERSION), GOOD),
            Renew::Loading(v, p) => (format!("Downloading version {v}… {:.0}%", p * 100.0), DIM),
            Renew::Ready(v) => (format!("Version {v} is ready. Restart VideoHunter to use it."), GOOD),
            Renew::Failed(e) => (e.clone(), BAD),
        };
        let ready = matches!(now, Renew::Ready(_));
        let label = match now {
            Renew::Checking | Renew::Loading(..) => None,
            _ => Some(if ready { "Restart now" } else { "Update VideoHunter" }),
        };
        if !action_row(ui, label, !ready || !self.working(), &text, color) {
        } else if ready {
            self.restart(ui.ctx());
        } else {
            *self.renew.lock().unwrap() = Renew::Checking;
            let (state, ctx) = (self.renew.clone(), ui.ctx().clone());
            thread::spawn(move || renew_self(&state, &ctx));
        }
    }

    fn update_row(&mut self, ui: &mut egui::Ui) {
        let now = self.update.lock().unwrap().clone();
        let label = (now != Update::Busy).then_some("Update yt-dlp");
        let (text, color) = match now {
            Update::Idle => ("If a site stops working, an update usually fixes it.".into(), DIM),
            Update::Busy => ("Updating yt-dlp. This can take a minute…".into(), DIM),
            Update::Done(Ok(t)) => (t, GOOD),
            Update::Done(Err(t)) => (t, BAD),
        };
        if action_row(ui, label, !self.working(), &text, color) {
            *self.update.lock().unwrap() = Update::Busy;
            let (update, version, ctx) = (self.update.clone(), self.version.clone(), ui.ctx().clone());
            thread::spawn(move || {
                let r = engine::update();
                *version.lock().unwrap() = engine::ytdlp().and_then(|e| engine::version(&e));
                *update.lock().unwrap() = Update::Done(r);
                ctx.request_repaint();
            });
        }
    }

    fn button_card(&mut self, ui: &mut egui::Ui) {
        card(ui, |ui| {
            ui.label(RichText::new("Browser button").font(semi(16.0)));
            ui.label(RichText::new("Adds a button to Chrome, Edge, Helium and similar browsers that sends videos to VideoHunter.").size(13.0).color(DIM));
            ui.add_space(4.0);
            if !self.button_ready {
                if ui.add(plain_button("Set up", 36.0)).clicked() {
                    self.button_error = link::set_up().err();
                    self.button_ready = link::is_set_up();
                }
            } else {
                let now = if self.settings.button_auto { "auto" } else { "manual" };
                if let Some(key) = choose(ui, None, [("manual", "Manual"), ("auto", "Automatic")].into_iter(), now) {
                    self.settings.button_auto = key == "auto";
                    self.settings.save();
                }
                let text = if self.settings.button_auto {
                    "Every video you watch for a few seconds is added to the list, newest first, while VideoHunter is open. Nothing is downloaded until you choose it."
                } else {
                    "Nothing is sent until you press the button on a page. Then VideoHunter looks for the videos right away."
                };
                ui.add(egui::Label::new(RichText::new(text).size(13.0).color(DIM)).wrap());
                if self.old_button.load(Ordering::Relaxed) {
                    ui.add(egui::Label::new(RichText::new(OLD_BUTTON).size(13.0).color(WARN)).wrap());
                }
                ui.add_space(6.0);
                for (n, text) in [
                    "Open the extensions page in your browser: chrome://extensions or edge://extensions",
                    "Turn on \"Developer mode\" on that page.",
                    "Press \"Load unpacked\", paste the folder from \"Copy folder path\", and choose it.",
                    "Pin VideoHunter from the puzzle icon, so the button is always there.",
                ].iter().enumerate() {
                    ui.add(egui::Label::new(RichText::new(format!("{}.  {text}", n + 1)).size(13.5)).wrap());
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.add(plain_button("Copy folder path", 36.0)).clicked() {
                        ui.ctx().copy_text(link::folder().display().to_string());
                    }
                    if ui.add(plain_button("Open folder", 36.0)).clicked() {
                        let _ = Command::new("explorer").arg(link::folder()).spawn();
                    }
                    if ui.add(plain_button("Remove", 36.0)).on_hover_text("Also remove VideoHunter on the browser's extensions page.").clicked() {
                        link::remove();
                        self.button_ready = link::is_set_up();
                    }
                });
            }
            if let Some(e) = &self.button_error {
                ui.label(RichText::new(e).color(BAD));
            }
        });
    }

    fn history_page(&mut self, ui: &mut egui::Ui) {
        page_title(ui, "History", "What you have downloaded. The list is only kept on this PC.");
        let all = self.history.all();
        if all.is_empty() {
            ui.label(RichText::new(if self.settings.history { "Nothing here yet." } else { "The history is turned off in Settings." }).color(DIM));
            return;
        }
        let mut again = None;
        ui.horizontal(|ui| {
            ui.label(RichText::new(if all.len() == 1 { "1 video".into() } else { format!("{} videos", all.len()) }).font(semi(18.0)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(plain_button("Clear history", 32.0)).on_hover_text("Clears the list. Your videos are not deleted.").clicked() {
                    self.history.clear();
                }
            });
        });
        ui.add_space(6.0);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, 64.0, all.len(), |ui, rows| {
            for e in &all[rows] {
                let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width() - 8.0, 64.0), egui::Sense::hover());
                ui.painter().rect(rect, 12.0, CARD, Stroke::new(1.0, BORDER), egui::StrokeKind::Inside);
                let there = e.file.is_file();
                let wide = rect.width() - if there { 250.0 } else { 160.0 };
                text_line(ui, rect.min + Vec2::new(16.0, 11.0), wide, &e.title, semi(14.5), if there { FG } else { DIM });
                let place = if there { e.file.parent().unwrap_or(Path::new("")).display().to_string() } else { "Moved or deleted".into() };
                text_line(ui, rect.min + Vec2::new(16.0, 34.0), wide, &format!("{}  ·  {}  ·  {place}", e.when, e.quality), FontId::proportional(13.0), DIM);
                let slot = |right: f32, w: f32| egui::Rect::from_min_size(egui::pos2(rect.right() - right - w, rect.center().y - 17.0), Vec2::new(w, 34.0));
                if there {
                    if ui.put(slot(12.0, 122.0), plain_button("Show in folder", 34.0)).clicked() {
                        let _ = Command::new("explorer").raw_arg(format!("/select,\"{}\"", e.file.display())).spawn();
                    }
                    if ui.put(slot(142.0, 70.0), plain_button("Play", 34.0)).clicked() {
                        let _ = Command::new("explorer").arg(&e.file).spawn();
                    }
                } else if ui.put(slot(12.0, 110.0), plain_button("Find again", 34.0)).on_hover_text(&e.page).clicked() {
                    again = Some(e.page.clone());
                }
            }
        });
        if let Some(page) = again
            && self.search.is_none()
        {
            self.url = page;
            self.page = Page::Fetch;
            self.find(&ui.ctx().clone(), false);
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.found(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Lad ikke yt-dlp og ffmpeg køre videre uden et vindue.
        self.jobs.iter().for_each(|j| j.stop.stop());
        if let Some(p) = &self.preview {
            p.stop.stop();
        }
        for s in self.search.iter().chain(&self.auto) {
            s.stop.stop();
        }
    }
}

impl App {
    fn draw(&mut self, ui: &mut egui::Ui) {
        let focused = ui.ctx().input(|i| i.focused);
        if focused && !self.focused && self.settings.auto_paste && self.search.is_none() && self.preview.is_none() {
            self.paste(false);
        }
        self.focused = focused;
        if self.search.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        }

        egui::Panel::left("nav")
            .exact_size(216.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::NONE.fill(SIDE).inner_margin(Margin::symmetric(14, 0)))
            .show(ui, |ui| self.sidebar(ui));
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(BG).inner_margin(Margin { left: 28, right: 24, top: 22, bottom: 0 }))
            .show(ui, |ui| match self.page {
                Page::Fetch => self.fetch_page(ui),
                Page::History => self.history_page(ui),
                Page::Settings => self.settings_page(ui),
            });
        self.preview_window(&ui.ctx().clone());
    }
}

fn main() -> eframe::Result {
    renew::own_exe(); // før en opdatering omdøber filen
    link::move_in();
    if link::from_browser() {
        link::host();
        return Ok(());
    }
    // Er der allerede et vindue, så giv det linket i stedet for at åbne et til.
    if let Some(url) = std::env::args().nth(1).filter(|a| engine::is_link(a))
        && link::claim().is_none()
        && link::deliver(&url, false).is_ok()
    {
        return Ok(());
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("VideoHunter")
            .with_inner_size([1040.0, 720.0])
            .with_min_inner_size([900.0, 560.0])
            .with_icon(egui::IconData { rgba: icon::icon_rgba(64), width: 64, height: 64 }),
        ..Default::default()
    };
    eframe::run_native("VideoHunter", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tegner programmet uden et vindue og giver det rigtige musehændelser.
    struct Hand {
        ctx: egui::Context,
        app: App,
        begun: Instant,
        /// Teksterne på skærmen og midten af hver, i den rækkefølge de er tegnet.
        texts: Vec<(String, egui::Pos2)>,
    }

    impl Hand {
        fn frame(&mut self, events: Vec<egui::Event>) {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(1040.0, 720.0))),
                time: Some(self.begun.elapsed().as_secs_f64()),
                events,
                ..Default::default()
            };
            self.app.found(&self.ctx.clone());
            let app = &mut self.app;
            let out = self.ctx.clone().run_ui(input, |ui| app.draw(ui));
            self.texts = out.shapes.iter().filter_map(|s| match &s.shape {
                // Kun det, der kan ses: resten af en lang liste er rullet væk.
                egui::Shape::Text(t) if s.clip_rect.shrink(12.0).contains(t.pos + t.galley.size() / 2.0) => Some((t.galley.text().to_string(), t.pos + t.galley.size() / 2.0)),
                _ => None,
            }).collect();
        }
        fn until(&mut self, what: &str, done: impl Fn(&App) -> bool) {
            let t = Instant::now();
            while !done(&self.app) {
                assert!(t.elapsed().as_secs() < 25, "ventede forgæves på: {what}");
                self.frame(vec![]);
                thread::sleep(Duration::from_millis(16));
            }
            self.frame(vec![]);
        }
        fn button(&mut self, x: f32, y: f32, pressed: bool) {
            let pos = egui::pos2(x, y);
            let e = egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            self.frame(vec![egui::Event::PointerMoved(pos), e]);
        }
        /// Den øverste tekst, der er præcis sådan.
        fn at(&self, text: &str) -> egui::Pos2 {
            self.texts.iter().rev().find(|t| t.0 == text).unwrap_or_else(|| panic!("{text:?} er ikke i {:?}", self.texts)).1
        }
        fn press(&mut self, text: &str) {
            let p = self.at(text);
            self.click(p.x, p.y);
        }
        fn click(&mut self, x: f32, y: f32) {
            self.frame(vec![egui::Event::PointerMoved(egui::pos2(x, y))]);
            self.button(x, y, true);
            self.button(x, y, false);
            self.frame(vec![]);
        }
    }

    fn pos(a: &App) -> f64 {
        a.preview.as_ref().map_or(-1.0, |p| p.screen.lock().unwrap().pos)
    }
    fn playing(a: &App) -> bool {
        a.preview.as_ref().is_some_and(|p| p.tex.is_some() && p.screen.lock().unwrap().length.is_some())
    }

    fn hand(page: &str) -> Hand {
        let ctx = egui::Context::default();
        let mut app = App::make(&ctx);
        app.settings.auto_paste = false;
        app.settings.button_auto = false;
        app.settings.history = true;
        app.settings.sound = false;
        app.settings.quality = "1080".into();
        app.settings.folder = PathBuf::from(std::env::var("VH_OUT").unwrap()).join(format!("vindue {page}"));
        app.url = format!("{}/{page}", std::env::var("VH_TEST").unwrap());
        let mut h = Hand { ctx, app, begun: Instant::now(), texts: vec![] };
        h.frame(vec![]);
        h.frame(vec![]);
        h
    }

    #[test]
    #[ignore]
    fn net_vindue_spol_pause_bladr() {
        let mut h = hand("album.html");
        h.press("Find videos");
        h.until("valgliste", |a| a.choices.len() == 2);
        h.frame(vec![]);
        let title = h.app.choices[0].found.title.clone();
        let p = h.at(&title);
        h.click(p.x, p.y); // titlen vælger fra og til
        assert!(h.app.choices[0].on && !h.app.choices[1].on);
        h.click(p.x, p.y);
        assert!(!h.app.choices[0].on);
        h.click(p.x, p.y - 60.0); // billedet
        h.until("afspilning", playing);

        assert!(!h.app.settings.sound);
        h.press("🔇  Sound off");
        h.at("🔊  Sound on");
        assert!(h.app.settings.sound && h.app.preview.as_ref().unwrap().sound.load(Ordering::Relaxed));

        let (x, y) = (h.at("Pause").x, h.at("Pause").y); // skyderen ligger til højre for knapperne
        h.button(x + 200.0, y, true);
        h.frame(vec![egui::Event::PointerMoved(egui::pos2(x + 300.0, y))]);
        h.frame(vec![egui::Event::PointerMoved(egui::pos2(x + 410.0, y))]);
        h.button(x + 410.0, y, false);
        h.frame(vec![]);
        assert!(h.app.preview.as_ref().unwrap().drag.is_none());
        assert!((5.0..7.5).contains(&pos(&h.app)), "spolede til {}", pos(&h.app));
        h.until("billeder efter spoling", |a| pos(a) > 6.5);

        h.click(x + 200.0, y - 150.0); // tryk på billedet = pause
        let at = pos(&h.app);
        assert!(h.app.preview.as_ref().unwrap().paused.load(Ordering::Relaxed));
        thread::sleep(Duration::from_millis(500));
        h.frame(vec![]);
        assert!(pos(&h.app) - at < 0.1);

        h.press("Next  ›");
        assert_eq!(h.app.preview.as_ref().unwrap().at, 1);
        h.until("næste video", playing);
        h.press("🔊  Sound on"); // valget følger med til den næste
        assert!(!h.app.settings.sound);
        h.press("Close");
        assert!(h.app.preview.is_none() && h.app.jobs.is_empty() && h.app.choices.len() == 2);
    }

    #[test]
    #[ignore]
    fn net_vindue_en_video_hentes_foerst_ved_tryk() {
        let mut h = hand("en.html");
        h.press("Find videos");
        h.until("listen", |a| a.choices.len() == 1);
        assert!(h.app.jobs.is_empty() && h.app.choices[0].on, "intet må hentes endnu");
        let title = h.app.choices[0].found.title.clone();
        let p = h.at(&title);
        h.click(p.x, p.y - 60.0);
        h.until("preview", playing);
        assert!(h.app.jobs.is_empty() && !h.app.settings.folder.exists());
        h.press("Download this");
        assert!(h.app.preview.is_none() && h.app.choices.is_empty() && h.app.jobs.len() == 1);
        h.until("hentet", |a| matches!(a.jobs[0].state(), State::Done { .. }));
        assert_eq!(std::fs::read_dir(&h.app.settings.folder).unwrap().count(), 1);

        // Linket står der endnu, så den samme video kan hentes som MP3.
        assert!(h.app.url.ends_with("en.html"));
        h.press("MP3");
        h.press("Find videos");
        h.until("listen igen", |a| a.choices.len() == 1);
        h.press("Save");
        h.until("begge hentet", |a| a.jobs.len() == 2 && a.jobs.iter().all(|j| matches!(j.state(), State::Done { existed: false, .. })));
        assert_eq!(std::fs::read_dir(&h.app.settings.folder).unwrap().count(), 2);
        // Krydset sidder lige før Paste.
        let p = h.at("Paste");
        h.click(p.x - 58.0, p.y);
        assert!(h.app.url.is_empty());
    }

    #[test]
    #[ignore]
    fn net_vindue_ti_videoer_henter_kun_de_valgte() {
        let mut h = hand("ti.html");
        h.press("Find videos");
        h.until("listen", |a| a.choices.len() == 10);
        for _ in 0..30 {
            h.frame(vec![]);
        }
        assert!(h.app.jobs.is_empty() && h.app.choices.iter().all(|c| !c.on), "intet må være valgt eller hentet");

        h.press("Save"); // hentknappen på den sidste synlige flise
        assert_eq!(h.app.jobs.len(), 1);
        let first = h.app.choices.iter().position(Choice::taken).unwrap();
        let others: Vec<String> = (0..10).filter(|i| *i != first).take(2).map(|i| h.app.choices[i].found.title.clone()).collect();
        for t in &others {
            let p = h.texts.iter().find(|x| &x.0 == t).unwrap().1;
            h.click(p.x, p.y);
        }
        h.press("Download 2 videos");
        assert_eq!((h.app.jobs.len(), h.app.choices.len()), (3, 10)); // listen bliver, så man kan vælge flere
        h.until("tre hentet", |a| {
            let count = |s: State| a.jobs.iter().filter(|j| j.state() == s).count();
            let line = line_up(&a.queue);
            assert!(count(State::Working) <= 1 && line.len() <= count(State::Waiting) + 1, "der må kun hentes én ad gangen");
            a.jobs.iter().all(|j| matches!(j.state(), State::Done { .. }))
        });
        assert_eq!(std::fs::read_dir(&h.app.settings.folder).unwrap().count(), 3);
        assert_eq!(h.app.choices.iter().filter(|c| c.taken()).count(), 3);
        h.press("MP3"); // en anden slags fil kan hentes af de samme videoer
        assert_eq!(h.app.choices.iter().filter(|c| c.taken()).count(), 0);
        h.press("1080p");
        assert_eq!(h.app.choices.iter().filter(|c| c.taken()).count(), 3);
        h.press("Close list");
        assert!(h.app.choices.is_empty() && h.app.jobs.len() == 3);
    }

    #[test]
    #[ignore]
    fn net_vindue_soeger_selv() {
        let mut h = hand("en.html");
        let base = std::env::var("VH_TEST").unwrap();
        // Et kopieret link bliver kun sat ind, både af sig selv og med knappen.
        h.app.pasted(Some(format!("{base}/album.html")), false);
        assert!(h.app.search.is_none() && h.app.url.ends_with("album.html"));
        h.app.pasted(Some(format!("{base}/en.html")), true);
        h.frame(vec![]);
        assert!(h.app.search.is_none() && h.app.url.ends_with("en.html"));
        h.press("Find videos");
        h.until("listen", |a| a.search.is_none() && a.choices.len() == 1);
        assert!(h.app.jobs.is_empty(), "intet hentes af sig selv");
        // Browserknappen søger altid og lægger til; det samme link to gange tæller én gang.
        let sent = |p: &str, auto: bool| link::Sent { url: format!("{base}/{p}"), auto };
        h.app.incoming.lock().unwrap().extend([sent("album.html", false), sent("album.html", false)]);
        h.frame(vec![]);
        assert_eq!(h.app.search.as_ref().map(|s| s.links), Some(1));
        h.until("begge", |a| a.search.is_none() && a.choices.len() == 3);
        assert!(h.app.choices[2].page.ends_with("en.html"), "det nyeste skal ligge øverst");
    }

    #[test]
    #[ignore]
    fn net_vindue_videoer_man_ser() {
        let mut h = hand("en.html");
        let base = std::env::var("VH_TEST").unwrap();
        let see = |h: &mut Hand, p: &str| {
            h.app.incoming.lock().unwrap().push(link::Sent { url: format!("{base}/{p}"), auto: true });
            h.frame(vec![]);
        };
        see(&mut h, "en.html");
        assert!(h.app.auto.is_none() && h.app.incoming.lock().unwrap().is_empty(), "manuel: der sker intet");
        h.app.settings.button_auto = true;
        h.app.url = "https://a.example/halvt skrevet".into();
        see(&mut h, "en.html");
        assert!(h.app.auto.is_some() && h.app.search.is_none(), "man skal kunne søge imens");
        h.until("den første", |a| a.auto.is_none() && a.choices.len() == 1);
        assert!(!h.app.choices[0].on && h.app.jobs.is_empty() && h.app.message.is_none());
        assert_eq!(h.app.url, "https://a.example/halvt skrevet");
        // Den nyeste lægger sig øverst, og preview bliver på den samme video.
        h.app.preview = Some(Preview::new(&h.ctx, 0, &h.app.choices[0].found, false));
        see(&mut h, "album.html");
        h.until("de næste", |a| a.auto.is_none() && a.choices.len() == 3);
        assert_eq!(h.app.preview.as_ref().unwrap().at, 2);
        assert!(h.app.choices[0].page.ends_with("album.html"));
        // Set igen: den rykker op uden et nyt opslag.
        see(&mut h, "en.html");
        assert!(h.app.auto.is_none() && h.app.choices[0].page.ends_with("en.html"));
        assert_eq!((h.app.preview.as_ref().unwrap().at, h.app.choices.len()), (0, 3));
        h.app.preview.take().unwrap().halt();
        // En side uden video siger ingenting.
        see(&mut h, "tom.html");
        h.until("ingenting", |a| a.auto.is_none());
        assert!(h.app.message.is_none() && h.app.choices.len() == 3);
        // Et link fra knappen søges der stadig på.
        h.app.incoming.lock().unwrap().push(link::Sent { url: format!("{base}/ti.html"), auto: false });
        h.frame(vec![]);
        h.until("ti mere", |a| a.search.is_none() && a.choices.len() == 13);
        // Listen vokser ikke uden ende, og det, man har valgt, bliver.
        h.app.choices[12].on = true; // den ældste
        for n in 0..210 {
            let found = Found { title: format!("nr. {n}"), duration: None, height: None, thumb: None, stream: None, target: Target::new(format!("https://a.example/{n}"), None) };
            h.app.put(format!("https://a.example/{n}"), Lookup { videos: vec![found], duplicates: 0 }, true, true);
        }
        assert_eq!((h.app.choices.len(), h.app.choices[0].found.title.as_str()), (200, "nr. 209"));
        assert!(h.app.choices.iter().any(|c| c.on));
    }

    /// En lang liste, som fra en kanal. Der er ingen billeder at hente.
    fn long(h: &mut Hand, count: usize) {
        let videos = (0..count).map(|i| Found {
            title: format!("{} nr. {i}", if i % 10 == 0 { "Blender Ærø Tips" } else { "Åben film" }),
            duration: Some(60.0), height: None, thumb: None, stream: None,
            target: Target::new(&format!("https://a.example/{i}"), None),
        }).collect();
        h.app.put("https://a.example".into(), Lookup { videos, duplicates: 0 }, false, false);
        h.frame(vec![]);
    }

    #[test]
    #[ignore]
    fn net_vindue_soeg_i_listen() {
        let mut h = hand("en.html");
        long(&mut h, 3);
        assert!(!h.texts.iter().any(|t| t.0 == "Search titles…")); // få videoer: intet felt
        h.app.choices.clear();
        long(&mut h, 100);
        h.press("Search titles…");
        h.frame(vec![egui::Event::Text("tips ÆRØ".into())]);
        h.frame(vec![]);
        h.at("10 of 100 videos");
        assert!(h.app.shown().iter().all(|i| i % 10 == 0));
        // Kun dem, der kan ses, bliver valgt, og de bliver ved med at være det.
        h.press("Select all");
        assert_eq!(h.app.choices.iter().filter(|c| c.on).count(), 10);
        h.app.filter = "nr. 57".into();
        h.frame(vec![]);
        h.at("1 of 100 videos");
        h.at("10 of the selected videos are hidden by your search.");
        h.at("Download 10 videos");
        h.app.filter = "findes ikke".into();
        h.frame(vec![]);
        h.at("No title has all of those words.");
        h.press("×");
        h.at("100 videos found");
        h.app.filter = "tips".into();
        h.app.preview = Some(Preview::new(&h.ctx, 10, &h.app.choices[10].found, false));
        h.frame(vec![]);
        h.frame(vec![]);
        h.at("2 of 10");
        h.press("Next  ›");
        assert_eq!(h.app.preview.as_ref().unwrap().at, 20);
    }

    #[test]
    #[ignore]
    fn net_vindue_lang_liste_er_let() {
        let mut h = hand("en.html");
        long(&mut h, 1500);
        let begun = || h.app.choices.iter().filter(|c| c.pic.begun.load(Ordering::Relaxed)).count();
        for _ in 0..200 {
            if begun() >= 6 {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!((3..60).contains(&begun()), "{} billeder", begun()); // kun dem omkring vinduet
        let pace = |h: &mut Hand| {
            let t = Instant::now();
            (0..40).for_each(|_| h.frame(vec![]));
            t.elapsed().as_secs_f64() * 1000.0 / 40.0
        };
        let list = pace(&mut h);
        let progress = || Arc::new(Mutex::new(Progress { state: State::Done { file: "x".into(), existed: false }, text: String::new(), part: 1.0 }));
        let jobs: Vec<Job> = h.app.choices.iter().map(|c| Job { title: c.found.title.clone(), page: String::new(), target: c.found.target.clone(), folder: "x".into(), want: Want::default(), thumb: c.thumb.clone(), pic: c.pic.clone(), tall: 0.0, progress: progress(), stop: Stop::default() }).collect();
        h.app.choices.clear();
        h.app.jobs = jobs;
        h.frame(vec![]);
        let jobs = pace(&mut h);
        println!("liste {list:.2} ms, hentninger {jobs:.2} ms pr. billede");
        assert!(list < 8.0 && jobs < 8.0, "liste {list:.2} ms, hentninger {jobs:.2} ms");
    }

    #[test]
    fn pladsen_i_koen() {
        let queue = Queue::default();
        let add = || {
            let progress = Arc::new(Mutex::new(Progress { state: State::Waiting, text: String::new(), part: 0.0 }));
            let w = Work { title: String::new(), page: String::new(), target: Target::new("https://a.dk", None), folder: "x".into(), want: Want::default(), log: false, progress: progress.clone(), stop: Stop::default() };
            let stop = w.stop.clone();
            queue.0.lock().unwrap().push_back(w);
            (progress, stop)
        };
        let jobs = [add(), add(), add()];
        let text = |i: usize| place_text(line_up(&queue).iter().position(|p| Arc::ptr_eq(p, &jobs[i].0)));
        assert_eq!([text(0), text(1), text(2)], ["Next in line", "Number 2 in line", "Number 3 in line"]);
        jobs[1].1.stop(); // en, der er stoppet, tæller ikke med
        assert_eq!([text(0), text(2)], ["Next in line", "Number 2 in line"]);
        queue.0.lock().unwrap().pop_front();
        assert_eq!([text(0), text(2)], ["Starting…", "Next in line"]);
    }

    #[test]
    fn bjaelken_glider() {
        // yt-dlp melder 4 % mere hvert halve sekund; vinduet tegner 60 gange i sekundet.
        let (mut g, mut before, mut still) = (Glide::new(0.0, 0.0), 0.0, 0);
        for frame in 1..=600 {
            let now = frame as f64 / 60.0;
            let goal = (now / 0.5).floor() as f32 * 0.04;
            let shown = g.step(goal, now);
            assert!(shown >= before && shown <= goal + 1e-6 && shown - before < 0.006, "{now}: {before} -> {shown} af {goal}");
            still += (frame > 60 && shown - before < 0.0002) as u32;
            before = shown;
        }
        assert!(still == 0 && before > 0.7, "stod stille {still} gange, endte på {before}");
        assert!((g.step(1.0, 100.0) - 1.0).abs() < 1e-3); // har siden været skjult, er den med igen
        assert_eq!(g.step(0.0, 100.1), 0.0); // forfra
    }

    #[test]
    #[ignore]
    fn net_vindue_viser_ny_udgave() {
        let mut h = hand("en.html");
        assert!(!h.texts.iter().any(|t| t.0 == "Restart to update"));
        *h.app.renew.lock().unwrap() = Renew::Ready("9.0.0".into());
        h.frame(vec![]);
        h.at("Restart to update");
        h.press("Find videos");
        assert!(h.app.search.is_some() && h.app.working());
        h.press("Restart to update"); // slået fra under en søgning
        assert!(matches!(&*h.app.renew.lock().unwrap(), Renew::Ready(_)));
        h.until("søgningen", |a| a.search.is_none());
    }

    #[test]
    #[ignore]
    fn net_vindue_viser_smagsproeve() {
        let mut h = hand("en.html");
        let url = std::env::var("VH_TEST").unwrap() + "/a.mp4";
        let mut l = engine::lookup(&url, &Stop::default(), &Watch::default()).unwrap().unwrap();
        l.videos[0].duration = Some(2509.0); // siden påstår 41:49
        h.app.put(url, l, false, false);
        h.until("den rigtige længde", |a| a.choices[0].short.lock().unwrap().is_some());
        assert!(h.texts.iter().any(|t| t.0.starts_with("Preview only  ·  0:08")) && !h.texts.iter().any(|t| t.0.contains("41:49")), "{:?}", h.texts);
    }

    #[test]
    #[ignore]
    fn net_vindue_flere_links_klip_og_historik() {
        let mut h = hand("en.html");
        let base = std::env::var("VH_TEST").unwrap();
        h.app.url.clear();
        h.frame(vec![]);
        h.app.settings.folder.pop();
        h.app.settings.folder.push("vindue flere");
        // Linjeskift, som når man kopierer en liste.
        h.press("Paste one or more links…");
        h.frame(vec![egui::Event::Paste(format!("{base}/en.html\n{base}/findesikke\n{base}/ti.html\n"))]);
        h.press("Find videos");
        h.until("begge sider", |a| a.search.is_none());
        assert_eq!(h.app.choices.len(), 11);
        assert!(h.app.choices[0].on && h.app.choices[1..].iter().all(|c| !c.on), "kun den alene er valgt på forhånd");
        assert!(h.app.message.as_ref().unwrap().0.starts_with("1 of 3 links gave no video"), "{:?}", h.app.message);
        assert!(h.app.jobs.is_empty());

        // Et klip fra den første video.
        let p = h.at(&h.app.choices[0].found.title.clone());
        h.click(p.x, p.y - 60.0);
        h.until("preview", playing);
        h.until("et sekund", |a| pos(a) > 1.0);
        h.press("Start here");
        h.press("End here");
        assert!(h.texts.iter().any(|t| t.0.contains("has to end after")), "for kort");
        h.until("lidt mere", |a| pos(a) > 3.5);
        h.press("End here");
        h.press("Download clip");
        assert!(h.app.preview.is_some() && h.app.jobs.len() == 1 && !h.app.choices[0].taken());
        h.press("Close");
        h.until("klippet", |a| matches!(a.jobs[0].state(), State::Done { .. }));

        // Et link fra browserknappen lægges til listen.
        h.app.incoming.lock().unwrap().push(link::Sent { url: format!("{base}/album.html"), auto: false });
        h.until("browserens link", |a| a.search.is_none() && a.choices.len() == 13);

        h.press("History");
        let title = h.app.jobs[0].title.clone();
        assert!(title.contains("(0:0"), "{title}");
        h.at(&title);
        h.press("Clear history");
        assert!(h.app.history.all().is_empty() && h.app.jobs.len() == 1);
    }
}
