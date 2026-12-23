//! What the pets below the dial pad have in common: pictures made of letters, one per dot,
//! the time that passes for a pet, and how it gets onto the screen.

use std::time::Duration;

use eframe::egui::{self, Color32};

use crate::theme::Palette;

pub type Sprite = &'static [&'static str];

const HEART: Sprite = &["r.r", "rrr", ".r."];
const SNORE: Sprite = &["zzzz", "..z.", ".z..", "zzzz"];

/// Size of the field one posture is drawn in; its lower edge is the floor.
pub const POSE: (i32, i32) = (30, 17);
/// How close the middle of a pet comes to the ends of its area.
pub const MARGIN: i32 = POSE.0 / 2;

/// The movements go on in steps of this many seconds.
const TICK: f64 = 0.125;
/// Steps per second, to give durations.
pub const SECOND: u32 = 8;
/// Without a graphics card a pet sleeps once the mouse has not moved for this long, in seconds.
const ALONE: f64 = 60.0;

/// Dots by their letters; a point is an empty one.
pub struct Canvas {
    pub width: i32,
    pub height: i32,
    pub dots: Vec<u8>,
}

impl Canvas {
    pub fn new(width: i32, height: i32) -> Canvas {
        Canvas { width, height, dots: vec![b'.'; (width * height).max(0) as usize] }
    }

    pub fn set(&mut self, x: i32, y: i32, dot: u8) {
        if dot != b'.' && (0..self.width).contains(&x) && (0..self.height).contains(&y) {
            self.dots[(y * self.width + x) as usize] = dot;
        }
    }

    pub fn draw(&mut self, sprite: &[&str], x: i32, y: i32) {
        self.slanted(sprite, x, y, i32::MAX);
    }

    /// Draws a picture that falls by one dot every so many columns.
    pub fn slanted(&mut self, sprite: &[&str], x: i32, y: i32, every: i32) {
        for (row, line) in (0..).zip(sprite) {
            for (column, dot) in (0..).zip(line.bytes()) {
                self.set(x + column, y + row + column / every, dot);
            }
        }
    }

    fn stamp(&mut self, other: &Canvas, x: i32, y: i32, mirrored: bool) {
        for (index, dot) in (0..).zip(&other.dots) {
            let (column, row) = (index % other.width, index / other.width);
            self.set(x + if mirrored { other.width - 1 - column } else { column }, y + row, *dot);
        }
    }
}

/// A ball on the floor: where its middle is and how far it rolls in a step.
#[derive(Debug, Clone, Copy)]
pub struct Ball {
    pub x: i32,
    pub speed: i32,
}

impl Ball {
    /// Comes rolling from the end that is farther away from this place.
    pub fn thrown(x: i32, width: i32) -> Ball {
        if x > width / 2 { Ball { x: 4, speed: 3 } } else { Ball { x: width - 5, speed: -3 } }
    }

    /// Rolls on; it comes back from the ends and gets slower, at every fourth `age`.
    pub fn roll(&mut self, width: i32, age: u32) {
        self.x += self.speed;
        if self.x <= 4 || self.x >= width - 5 {
            self.x = self.x.clamp(4, (width - 5).max(4));
            self.speed = -self.speed;
        }
        if age.is_multiple_of(4) {
            self.speed -= self.speed.signum();
        }
    }
}

/// What every pet needs to live.
#[derive(Debug, Clone, Copy)]
pub struct Life {
    /// Where its middle is, in dots.
    pub x: i32,
    pub left: bool,
    /// Steps since its action began, and after how many it ends if it does not by itself.
    pub age: u32,
    pub lasts: u32,
    /// Steps for which hearts still rise.
    pub hearts: u32,
    /// Up to when it has moved, in the time of the window.
    clock: Option<f64>,
    seed: u64,
}

impl Default for Life {
    fn default() -> Life {
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |now| now.as_nanos() as u64);
        // Spread over all bits: the clock alone gives pets started together the same life.
        Life::new(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(31).wrapping_mul(0xbf58_476d_1ce4_e5b9))
    }
}

impl Life {
    pub fn new(seed: u64) -> Life {
        Life { x: 3 * MARGIN, left: false, age: 0, lasts: 3 * SECOND, hearts: 0, clock: None, seed: seed | 1 }
    }

    /// A number from 0 up to, but not including, this one.
    pub fn random(&mut self, below: u32) -> u32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        ((self.seed >> 32) % u64::from(below.max(1))) as u32
    }

    /// Any place it can go to.
    pub fn somewhere(&mut self, width: i32) -> i32 {
        MARGIN + self.random((width - 2 * MARGIN).max(1) as u32) as i32
    }

    /// Goes towards a place, at most this many dots. Returns whether it is there.
    pub fn approach(&mut self, to: i32, dots: i32, width: i32) -> bool {
        let to = to.clamp(MARGIN, (width - MARGIN).max(MARGIN));
        if self.x != to {
            self.left = to < self.x;
        }
        self.x += (to - self.x).clamp(-dots, dots);
        self.x == to
    }
}

pub trait Pet: Copy {
    fn life(&self) -> &Life;
    fn life_mut(&mut self) -> &mut Life;

    /// Moves everything on by one step.
    fn step(&mut self, width: i32);
    /// The user clicked on it.
    fn stroke(&mut self);
    /// Falls asleep, unless it sleeps already.
    fn doze(&mut self);
    fn sleeps(&self) -> bool;
    /// Whether every step looks different.
    fn moves(&self) -> bool;
    /// The pet alone, looking to the right, in a field of the size `POSE`.
    fn pose(&self) -> Canvas;
    /// Draws what there is around it; `top` is the upper edge of the pet.
    fn surroundings(&self, canvas: &mut Canvas, top: i32);

    /// Learns whether a call rings. Returns whether that keeps it up.
    fn hear(&mut self, _ringing: bool, _width: i32) -> bool {
        false
    }

    /// Draws the pet on the lower edge of the area and lets it live. `click` is where the user
    /// clicked. Without a graphics card (`software`) every picture is costly: then it moves in
    /// fewer pictures, and sleeps without any while nobody looks after it.
    fn show(&mut self, ui: &egui::Ui, area: egui::Rect, click: Option<egui::Pos2>, ringing: bool, software: bool) {
        // Larger where there is room, and always in whole pixels of the screen.
        let size = (area.height() / (POSE.1 + 3) as f32).floor().clamp(2.0, 3.0);
        let ppp = ui.ctx().pixels_per_point();
        let dot = (size * ppp).round().max(1.0) / ppp;
        let (width, height) = ((area.width() / dot) as i32, (area.height() / dot) as i32);
        let snap = |v: f32| (v * ppp).round() / ppp;
        let origin = egui::pos2(snap(area.left()), snap(area.bottom()) - height as f32 * dot);

        let (now, focused, idle) = ui.input(|i| (i.time, i.focused, f64::from(i.pointer.time_since_last_movement())));
        let kept_up = self.hear(ringing, width);
        if area.height() < size * POSE.1 as f32 {
            return;
        }
        let alone = software && !kept_up && (!focused || idle > ALONE);
        if alone {
            self.nap(now);
        }
        let since = *self.life_mut().clock.get_or_insert(now);
        let steps = ((now - since) / TICK).floor().max(0.0);
        self.life_mut().clock = Some(since + steps * TICK);
        // After a while out of sight it goes on from where it was.
        for _ in 0..steps.min(f64::from(SECOND)) as u32 {
            self.step(width);
        }
        let corner = egui::vec2((self.life().x - MARGIN) as f32, (height - POSE.1) as f32) * dot;
        let place = egui::Rect::from_min_size(origin + corner, egui::vec2(POSE.0 as f32, POSE.1 as f32) * dot);
        if click.is_some_and(|at| place.contains(at)) {
            self.stroke();
        }

        let (dark, palette) = (ui.visuals().dark_mode, Palette::of(ui));
        let scene = self.scene(width, height);
        let mut mesh = egui::Mesh::default();
        for (y, row) in (0..).zip(scene.dots.chunks(width.max(1) as usize)) {
            // Dots of one colour side by side are one rectangle.
            let mut x = 0;
            for run in row.chunk_by(|a, b| a == b) {
                if let Some(colour) = colour(run[0], dark, [palette.soft, palette.strong]) {
                    let corner = origin + egui::vec2(x as f32, y as f32) * dot;
                    mesh.add_colored_rect(egui::Rect::from_min_size(corner, egui::vec2(run.len() as f32 * dot, dot)), colour);
                }
                x += run.len();
            }
        }
        ui.painter().add(mesh);

        if !alone && ui.input(|i| i.viewport().visible()) != Some(false) {
            let steps = self.unchanged(width, height).max(if software { 2 } else { 1 });
            let wait = self.life().clock.unwrap_or(now) + f64::from(steps) * TICK - now;
            ui.ctx().request_repaint_after(Duration::from_secs_f64(wait.max(0.01)));
        }
    }

    /// Sleeps until it is no longer alone; time does not pass for it.
    fn nap(&mut self, now: f64) {
        self.doze();
        let life = self.life_mut();
        // The next step ends it.
        life.lasts = 0;
        life.hearts = 0;
        life.clock = Some(now);
    }

    /// After how many steps there is something new to see.
    fn unchanged(&self, width: i32, height: i32) -> u32 {
        let life = self.life();
        if self.moves() || life.hearts > 0 {
            return 1;
        }
        let look = |age| {
            let mut later = *self;
            later.life_mut().age = age;
            later.scene(width, height).dots
        };
        let now = look(life.age);
        let left = life.lasts.saturating_sub(life.age).max(1);
        (1..left).find(|steps| look(life.age + steps) != now).unwrap_or(left)
    }

    /// Everything there is to see in an area of this many dots.
    fn scene(&self, width: i32, height: i32) -> Canvas {
        let mut c = Canvas::new(width, height);
        let (life, top) = (self.life(), height - POSE.1);
        c.stamp(&self.pose(), life.x - MARGIN, top, life.left);
        self.surroundings(&mut c, top);
        if self.sleeps() {
            // Z after Z rises above it.
            let rise = (life.age / 8 % 5) as i32;
            let side = if life.left { -1 } else { 1 };
            c.draw(SNORE, life.x + side * (10 + rise / 2) - 2, top + 3 - rise);
        }
        if life.hearts > 0 {
            for (index, x) in (0..).zip([-13, 11, -10]) {
                let rise = (life.hearts as i32 + 5 * index) % 14;
                // They rise while their number falls.
                c.draw(HEART, life.x + x, top + rise - 1);
            }
        }
        c
    }
}

/// The colour of a dot; none where the page shows through. `texts` are the soft and the strong
/// colour of texts on the page.
fn colour(dot: u8, dark: bool, texts: [Color32; 2]) -> Option<Color32> {
    let rgb = Color32::from_rgb;
    Some(match dot {
        b'#' if dark => rgb(122, 72, 38),
        b'#' => rgb(84, 48, 28),
        b'o' => rgb(240, 160, 80),
        b'd' => rgb(208, 120, 48),
        b'w' => rgb(255, 240, 216),
        b'p' => rgb(240, 136, 144),
        b'e' => rgb(32, 28, 32),
        // A nose, which ends the picture and must not get lost on a dark page.
        b'n' if dark => rgb(104, 88, 92),
        b'n' => rgb(32, 28, 32),
        b'b' => rgb(206, 146, 90),
        b'h' => rgb(156, 94, 54),
        b's' => rgb(98, 82, 84),
        b'm' => rgb(136, 104, 76),
        b'T' => rgb(20, 120, 112),
        b't' => rgb(80, 196, 184),
        b'y' => rgb(168, 196, 40),
        b'Y' => rgb(240, 248, 190),
        b'r' => rgb(232, 72, 96),
        b'z' => texts[0],
        b'Z' => texts[1],
        _ => return None,
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Pictures have to be rectangles of dots with a colour.
    pub fn check(sprites: &[&[&str]]) {
        for sprite in sprites {
            for line in *sprite {
                assert_eq!(line.len(), sprite[0].len(), "{line}");
                assert!(line.bytes().all(|dot| dot == b'.' || colour(dot, false, [Color32::GRAY; 2]).is_some()), "{line}");
            }
        }
    }

    /// Shows a pet at this time, and returns how long the window may wait for the next picture.
    pub fn draw(ctx: &egui::Context, pet: &mut impl Pet, time: f64, focused: bool, ringing: bool, software: bool) -> Duration {
        let events = if time < 0.1 { vec![egui::Event::PointerMoved(egui::pos2(5.0, 5.0))] } else { Vec::new() };
        let input = egui::RawInput { time: Some(time), focused, events, ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| {
            let area = egui::Rect::from_min_size(egui::pos2(0.0, 100.0), egui::vec2(262.0, 62.0));
            pet.show(ui, area, None, ringing, software);
        });
        output.textures_delta.clear(); // nothing is drawn for real
        output.viewport_output[&egui::ViewportId::ROOT].repaint_delay
    }

    #[test]
    fn common_pictures_are_rectangles_of_known_dots() {
        check(&[HEART, SNORE]);
    }
}
