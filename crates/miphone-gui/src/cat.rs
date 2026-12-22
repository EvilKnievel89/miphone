//! A cat in pixels that lives below the dial pad, if the user lets it. It strolls about, sits,
//! washes itself, plays with a ball of wool and sleeps; a click on it makes it purr.
//!
//! Everything is drawn by the program from the small pictures below, one letter per dot.

use std::time::Duration;

use eframe::egui::{self, Color32};

use crate::theme::Palette;

type Sprite = &'static [&'static str];

/// The head from the front, and the row with the eyes when they are closed.
const HEAD: Sprite = &[
    ".#.......#.",
    "#o#.....#o#",
    "#po#####op#",
    "#oodododoo#",
    "#ooooooooo#",
    "#oeoooooeo#",
    "#oewwpwweo#",
    ".#wwwwwww#.",
    "..#######..",
];
const CLOSED: (i32, [&str; 2]) = (5, ["#ooooooooo#", "#o##wpw##o#"]);
/// The body from the side, without legs.
const BODY: Sprite = &[
    "..##############.",
    ".#oodoodoodooooo#",
    "#ooodoodoodooooo#",
    "#ooodoodoodooooo#",
    "#ooooooooooooooo#",
    "#owwwwwwwwwwwwoo#",
    ".###############.",
];
const LEG: Sprite = &[".oo.", "#oo#", "#oo#", "#ww#", ".##."];
const FAR_LEG: Sprite = &[".dd.", "#dd#", "#dd#", "#dd#", ".##."];
const TAILS: [Sprite; 2] = [
    &[".##...", "#oo#..", "#do#..", ".#oo#.", ".#do#.", "..#oo#", "..#ooo", "...#oo"],
    &["......", "##....", "#oo#..", "#ddo#.", ".#ooo#", "..#do#", "..#ooo", "...#oo"],
];
/// Sitting, seen from the front, below the head.
const SITTING: Sprite = &[
    "..#ooooooo#..",
    "..#owwwwwo#..",
    ".#oowwwwwoo#.",
    ".#doowwwood#.",
    "#ooo#ooo#ooo#",
    "#ddo#ooo#odd#",
    "#ooo#w#w#ooo#",
    ".###########.",
];
const SITTING_TAILS: [Sprite; 2] = [
    &["......", "......", "####..", "oodo#.", "ooooo#", "#####."],
    &["...##.", "..#oo#", "###od#", "oodoo#", "oooo#.", "####.."],
];
/// A paw held to the mouth.
const PAW: Sprite = &[".##.", "#ww#", "#oo#", "#oo#", ".#oo"];
/// Curled up; the head lies in front of it.
const CURLED: Sprite = &[
    ".....#########......",
    "...##oodoodoo##.....",
    "..#ooodoodoodoo##...",
    ".#oooodoodoodoooo#..",
    ".#oooodoodoodooooo#.",
    "#ooooooooooooooooo#.",
    "#oooooooooooooooooo#",
    "#ddoddoooooooooooo#.",
    ".##################.",
];
/// The front legs stretched out on the floor.
const REACHING: Sprite = &["oooooooo##.", "ooooooowww#", "##########."];
const WOOL: [Sprite; 2] = [
    &["..TTT..", ".TtTtT.", "TttTttT", "TTttTtT", "TtTttTT", ".TtTtT.", "..TTT.."],
    &["..TTT..", ".TttTT.", "TtTTttT", "TTttTtT", "TtttTtT", ".TTTtT.", "..TTT.."],
];
const HEART: Sprite = &["r.r", "rrr", ".r."];
const SNORE: Sprite = &["zzzz", "..z.", ".z..", "zzzz"];

/// Size of the field one posture is drawn in, and the floor in it.
const POSE: (i32, i32) = (30, 17);
/// How close the middle of the cat comes to the ends of its area.
const MARGIN: i32 = POSE.0 / 2;

/// The movements go on in steps of this many seconds.
const TICK: f64 = 0.125;
/// Steps per second, to give durations.
const SECOND: u32 = 8;
/// Without a graphics card it sleeps once the mouse has not moved for this long, in seconds.
const ALONE: f64 = 60.0;

/// Dots by their letters; a point is an empty one.
struct Canvas {
    width: i32,
    height: i32,
    dots: Vec<u8>,
}

impl Canvas {
    fn new(width: i32, height: i32) -> Canvas {
        Canvas { width, height, dots: vec![b'.'; (width * height).max(0) as usize] }
    }

    fn set(&mut self, x: i32, y: i32, dot: u8) {
        if dot != b'.' && (0..self.width).contains(&x) && (0..self.height).contains(&y) {
            self.dots[(y * self.width + x) as usize] = dot;
        }
    }

    fn draw(&mut self, sprite: &[&str], x: i32, y: i32) {
        self.slanted(sprite, x, y, i32::MAX);
    }

    /// Draws a picture that falls by one dot every so many columns.
    fn slanted(&mut self, sprite: &[&str], x: i32, y: i32, every: i32) {
        for (row, line) in (0..).zip(sprite) {
            for (column, dot) in (0..).zip(line.bytes()) {
                self.set(x + column, y + row + column / every, dot);
            }
        }
    }

    fn head(&mut self, x: i32, y: i32, awake: bool) {
        self.draw(HEAD, x, y);
        if !awake {
            self.draw(&CLOSED.1, x, y + CLOSED.0);
        }
    }

    fn stamp(&mut self, other: &Canvas, x: i32, y: i32, mirrored: bool) {
        for (index, dot) in (0..).zip(&other.dots) {
            let (column, row) = (index % other.width, index / other.width);
            self.set(x + if mirrored { other.width - 1 - column } else { column }, y + row, *dot);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Walk { to: i32 },
    Sit,
    Wash,
    Sleep,
    Stretch,
    /// Runs after the ball of wool, and hits it this many times more.
    Play { hits: u32 },
    Purr,
}

/// The ball of wool: where its middle is and how far it rolls in a step.
#[derive(Debug, Clone, Copy)]
struct Ball {
    x: i32,
    speed: i32,
}

/// The cat with all that belongs to it.
pub struct Cat {
    /// Where its middle is, in dots.
    x: i32,
    left: bool,
    action: Action,
    /// Steps since the action began, and after how many it ends if it does not by itself.
    age: u32,
    lasts: u32,
    ball: Option<Ball>,
    /// Steps for which hearts still rise.
    hearts: u32,
    /// Up to when it has moved, in the time of the window.
    clock: Option<f64>,
    seed: u64,
}

impl Default for Cat {
    fn default() -> Cat {
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |now| now.as_nanos() as u64);
        // Spread over all bits: the clock alone gives cats started together the same life.
        Cat::new(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(31).wrapping_mul(0xbf58_476d_1ce4_e5b9))
    }
}

impl Cat {
    fn new(seed: u64) -> Cat {
        Cat { x: 3 * MARGIN, left: false, action: Action::Sit, age: 0, lasts: 3 * SECOND, ball: None, hearts: 0, clock: None, seed: seed | 1 }
    }

    /// A number from 0 up to, but not including, this one.
    fn random(&mut self, below: u32) -> u32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        ((self.seed >> 32) % u64::from(below.max(1))) as u32
    }

    fn begin(&mut self, action: Action, lasts: u32) {
        (self.action, self.age, self.lasts) = (action, 0, lasts);
        self.ball = None;
    }

    /// Sleeps until it is no longer alone; time does not pass for it.
    fn nap(&mut self, now: f64) {
        if self.action != Action::Sleep {
            self.begin(Action::Sleep, 0);
        }
        // The next step ends it.
        self.lasts = 0;
        self.hearts = 0;
        self.clock = Some(now);
    }

    /// Chooses what comes next.
    fn go_on(&mut self, width: i32) {
        if self.action == Action::Sleep {
            return self.begin(Action::Stretch, 2 * SECOND);
        }
        loop {
            let (action, lasts) = match self.random(12) {
                0..=2 => (Action::Sit, 3 * SECOND + self.random(5 * SECOND)),
                3 | 4 => (Action::Wash, 3 * SECOND + self.random(3 * SECOND)),
                5 => (Action::Sleep, 12 * SECOND + self.random(12 * SECOND)),
                6 | 7 => (Action::Play { hits: 2 + self.random(3) }, 20 * SECOND),
                _ => (Action::Walk { to: MARGIN + self.random((width - 2 * MARGIN).max(1) as u32) as i32 }, 60 * SECOND),
            };
            if std::mem::discriminant(&action) != std::mem::discriminant(&self.action) {
                self.begin(action, lasts);
                break;
            }
        }
        if let Action::Play { .. } = self.action {
            // The ball comes rolling from the end that is farther away.
            let from_left = self.x > width / 2;
            self.ball = Some(if from_left { Ball { x: 4, speed: 3 } } else { Ball { x: width - 5, speed: -3 } });
        }
    }

    /// Draws the cat on the lower edge of the area and lets it live. `click` is where the user
    /// clicked. Without a graphics card (`software`) every picture is costly: then it moves in
    /// fewer pictures, and sleeps without any while nobody looks after it.
    pub fn show(&mut self, ui: &egui::Ui, area: egui::Rect, click: Option<egui::Pos2>, software: bool) {
        // Larger where there is room, and always in whole pixels of the screen.
        let size = (area.height() / (POSE.1 + 3) as f32).floor().clamp(2.0, 3.0);
        if area.height() < size * POSE.1 as f32 {
            return;
        }
        let ppp = ui.ctx().pixels_per_point();
        let dot = (size * ppp).round().max(1.0) / ppp;
        let (width, height) = ((area.width() / dot) as i32, (area.height() / dot) as i32);
        let snap = |v: f32| (v * ppp).round() / ppp;
        let origin = egui::pos2(snap(area.left()), snap(area.bottom()) - height as f32 * dot);

        let (now, focused, idle) = ui.input(|i| (i.time, i.focused, f64::from(i.pointer.time_since_last_movement())));
        let alone = software && (!focused || idle > ALONE);
        if alone {
            self.nap(now);
        }
        let since = *self.clock.get_or_insert(now);
        let steps = ((now - since) / TICK).floor().max(0.0);
        self.clock = Some(since + steps * TICK);
        // After a while out of sight it goes on from where it was.
        for _ in 0..steps.min(f64::from(SECOND)) as u32 {
            self.step(width);
        }
        let place = egui::Rect::from_min_size(origin + egui::vec2((self.x - MARGIN) as f32, (height - POSE.1) as f32) * dot, egui::vec2(POSE.0 as f32, POSE.1 as f32) * dot);
        if click.is_some_and(|at| place.contains(at)) {
            self.stroke();
        }

        let (dark, snore) = (ui.visuals().dark_mode, Palette::of(ui).soft);
        let scene = self.scene(width, height);
        let mut mesh = egui::Mesh::default();
        for (y, row) in (0..).zip(scene.dots.chunks(width.max(1) as usize)) {
            // Dots of one colour side by side are one rectangle.
            let mut x = 0;
            for run in row.chunk_by(|a, b| a == b) {
                if let Some(colour) = colour(run[0], dark, snore) {
                    let corner = origin + egui::vec2(x as f32, y as f32) * dot;
                    mesh.add_colored_rect(egui::Rect::from_min_size(corner, egui::vec2(run.len() as f32 * dot, dot)), colour);
                }
                x += run.len();
            }
        }
        ui.painter().add(mesh);

        if !alone && ui.input(|i| i.viewport().visible()) != Some(false) {
            let steps = self.unchanged().max(if software { 2 } else { 1 });
            let wait = self.clock.unwrap_or(now) + f64::from(steps) * TICK - now;
            ui.ctx().request_repaint_after(Duration::from_secs_f64(wait.max(0.01)));
        }
    }

    /// After how many steps there is something new to see.
    fn unchanged(&self) -> u32 {
        let moving = matches!(self.action, Action::Walk { .. } | Action::Play { .. });
        if moving || self.hearts > 0 {
            return 1;
        }
        let look = |age| {
            let cat = Cat { age, ..*self };
            (cat.pose().dots, cat.snore())
        };
        let now = look(self.age);
        let left = self.lasts.saturating_sub(self.age).max(1);
        (1..left).find(|steps| look(self.age + steps) != now).unwrap_or(left)
    }

    /// How far the Z above the sleeping cat has risen.
    fn snore(&self) -> Option<i32> {
        (self.action == Action::Sleep).then_some((self.age / 8 % 5) as i32)
    }

    /// Moves everything on by one step.
    fn step(&mut self, width: i32) {
        let (first, last) = (MARGIN, (width - MARGIN).max(MARGIN));
        self.age += 1;
        self.hearts = self.hearts.saturating_sub(1);
        let mut done = self.age >= self.lasts;
        match self.action {
            Action::Walk { to } => {
                let to = to.clamp(first, last);
                if self.x != to {
                    self.left = to < self.x;
                }
                self.x += (to - self.x).signum();
                done |= self.x == to;
            }
            Action::Play { hits } => {
                if let Some(mut ball) = self.ball {
                    ball.x += ball.speed;
                    if ball.x <= 4 || ball.x >= width - 5 {
                        ball.x = ball.x.clamp(4, (width - 5).max(4));
                        ball.speed = -ball.speed;
                    }
                    if self.age.is_multiple_of(4) {
                        ball.speed -= ball.speed.signum();
                    }
                    let way = ball.x - self.x;
                    if way.abs() > 11 {
                        self.left = way < 0;
                        self.x += way.signum() * (way.abs() - 11).min(2);
                    } else if hits == 0 {
                        done = true;
                    } else {
                        // Towards the side with more room, so that it does not stay in a corner.
                        let away = if ball.x < width / 4 { 1 } else if ball.x > width * 3 / 4 { -1 } else if self.left { -1 } else { 1 };
                        ball.speed = away * (3 + self.random(3) as i32);
                        self.action = Action::Play { hits: hits - 1 };
                    }
                    self.ball = Some(ball);
                }
            }
            _ => {}
        }
        self.x = self.x.clamp(first, last);
        if done {
            self.go_on(width);
        }
    }

    /// It was stroked. A sleeping cat sleeps on.
    fn stroke(&mut self) {
        self.hearts = 3 * SECOND;
        if self.action != Action::Sleep {
            self.begin(Action::Purr, 3 * SECOND);
        }
    }

    #[cfg(test)]
    pub fn purrs(&self) -> bool {
        self.action == Action::Purr
    }

    /// The cat alone, looking to the right.
    fn pose(&self) -> Canvas {
        let mut c = Canvas::new(POSE.0, POSE.1);
        let age = self.age as i32;
        // A short blink every few seconds.
        let awake = age % 26 < 24;
        match self.action {
            Action::Walk { .. } | Action::Play { .. } => {
                let phase = (age % 4) as usize;
                let (one, other) = ([-2, 0, 2, 0][phase], [2, 0, -2, 0][phase]);
                let (one_up, other_up) = (i32::from(phase == 1), i32::from(phase == 3));
                let bob = i32::from(phase % 2 == 1);
                c.draw(TAILS[(age / 3 % 2) as usize], 1, 2 + bob);
                c.draw(FAR_LEG, 8 + one, 12 - one_up);
                c.draw(FAR_LEG, 17 + other, 12 - other_up);
                c.draw(BODY, 5, 6 + bob);
                c.draw(LEG, 6 + other, 12 - other_up);
                c.draw(LEG, 15 + one, 12 - one_up);
                c.head(17, 1 + bob, awake);
            }
            Action::Sit | Action::Wash | Action::Purr => {
                let purring = self.action == Action::Purr;
                c.draw(SITTING_TAILS[usize::from(age % 20 > 13)], 20, 11);
                c.draw(SITTING, 8, 9);
                if self.action == Action::Wash {
                    // The paw goes over the face, and the head nods to it.
                    let down = age / 2 % 2;
                    c.head(9, 1 + down, false);
                    c.draw(PAW, 16, 6 + down);
                    if down == 1 {
                        c.set(15, 9, b'p');
                    }
                } else {
                    c.head(9, 1, awake && !purring);
                }
            }
            Action::Sleep => {
                c.draw(CURLED, 2, 8);
                if age / 8 % 2 == 1 {
                    c.draw(&CURLED[..5], 2, 7);
                }
                c.head(15, 8, false);
            }
            Action::Stretch => {
                c.draw(TAILS[(age / 3 % 2) as usize], 0, 1);
                c.draw(FAR_LEG, 6, 12);
                c.slanted(BODY, 4, 5, 4);
                c.draw(LEG, 4, 12);
                c.draw(REACHING, 18, 14);
                c.head(16, 6, false);
            }
        }
        c
    }

    /// Everything there is to see in an area of this many dots.
    fn scene(&self, width: i32, height: i32) -> Canvas {
        let mut c = Canvas::new(width, height);
        let top = height - POSE.1;
        c.stamp(&self.pose(), self.x - MARGIN, top, self.left);
        if let Some(ball) = self.ball {
            c.draw(WOOL[(ball.x / 3 % 2) as usize], ball.x - 3, height - 7);
        }
        let side = if self.left { -1 } else { 1 };
        if let Some(rise) = self.snore() {
            c.draw(SNORE, self.x + side * (10 + rise / 2) - 2, top + 3 - rise);
        }
        if self.hearts > 0 {
            for (index, x) in (0..).zip([-13, 11, -10]) {
                let rise = (self.hearts as i32 + 5 * index) % 14;
                // They rise while their number falls.
                c.draw(HEART, self.x + x, top + rise - 1);
            }
        }
        c
    }
}

/// The colour of a dot; none where the page shows through.
fn colour(dot: u8, dark: bool, snore: Color32) -> Option<Color32> {
    let rgb = Color32::from_rgb;
    Some(match dot {
        b'#' if dark => rgb(122, 72, 38),
        b'#' => rgb(84, 48, 28),
        b'o' => rgb(240, 160, 80),
        b'd' => rgb(208, 120, 48),
        b'w' => rgb(255, 240, 216),
        b'p' => rgb(240, 136, 144),
        b'e' => rgb(32, 28, 32),
        b'T' => rgb(20, 120, 112),
        b't' => rgb(80, 196, 184),
        b'r' => rgb(232, 72, 96),
        b'z' => snore,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_are_rectangles_of_known_dots() {
        let all = [HEAD, &CLOSED.1, BODY, LEG, FAR_LEG, TAILS[0], TAILS[1], SITTING, SITTING_TAILS[0], SITTING_TAILS[1], PAW, CURLED, REACHING, WOOL[0], WOOL[1], HEART, SNORE];
        for sprite in all {
            for line in sprite {
                assert_eq!(line.len(), sprite[0].len(), "{line}");
                assert!(line.bytes().all(|dot| dot == b'.' || colour(dot, false, Color32::GRAY).is_some()), "{line}");
            }
        }
    }

    #[test]
    fn does_everything_and_stays_in_its_area() {
        let mut cat = Cat::new(7);
        let mut seen = std::collections::HashSet::new();
        for _ in 0..20 * 60 * SECOND {
            cat.step(87);
            seen.insert(std::mem::discriminant(&cat.action));
            assert!((MARGIN..=87 - MARGIN).contains(&cat.x), "{}", cat.x);
            assert!(cat.ball.is_none_or(|ball| (4..=82).contains(&ball.x)));
        }
        assert_eq!(seen.len(), 6, "all but purring, which takes a user");
    }

    #[test]
    fn without_a_graphics_card_it_draws_nothing_while_alone() {
        let ctx = egui::Context::default();
        let mut cat = Cat::new(7);
        let mut draw = |time: f64, focused: bool, software: bool| {
            let events = if time < 0.1 { vec![egui::Event::PointerMoved(egui::pos2(5.0, 5.0))] } else { Vec::new() };
            let input = egui::RawInput { time: Some(time), focused, events, ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| {
                let area = egui::Rect::from_min_size(egui::pos2(0.0, 100.0), egui::vec2(262.0, 62.0));
                cat.show(ui, area, None, software);
            });
            output.textures_delta.clear(); // nothing is drawn for real
            (cat.action, output.viewport_output[&egui::ViewportId::ROOT].repaint_delay)
        };
        // The first pictures of a window come at once, whatever is in them.
        for time in [0.0, 0.1, 0.2] {
            draw(time, true, true);
        }
        let (action, wait) = draw(0.3, true, true);
        assert!(action == Action::Sit && wait < Duration::from_secs(5), "{action:?} {wait:?}");
        let (action, wait) = draw(1.0, false, true);
        assert!(action == Action::Sleep && wait > Duration::from_secs(3600), "{action:?} {wait:?}");
        let (action, wait) = draw(500.0, true, true);
        assert!(action == Action::Sleep && wait > Duration::from_secs(3600), "the mouse rests: {action:?} {wait:?}");
        // With a graphics card it wakes up and lives on, looked at or not.
        draw(500.2, false, false);
        let (action, wait) = draw(500.4, false, false);
        assert!(action == Action::Stretch && wait < Duration::from_secs(1), "{action:?} {wait:?}");
    }

    #[test]
    fn asks_for_a_picture_when_something_changes() {
        let mut cat = Cat::new(7);
        cat.begin(Action::Sit, 100);
        let before = cat.pose().dots;
        let steps = cat.unchanged();
        assert!(steps > 1, "nothing moves at first");
        for _ in 1..steps {
            cat.step(87);
            assert!(cat.pose().dots == before);
        }
        cat.step(87);
        assert!(cat.pose().dots != before);
        cat.begin(Action::Walk { to: 60 }, 100);
        assert_eq!(cat.unchanged(), 1);
    }

    #[test]
    fn purrs_when_stroked_but_sleeps_on() {
        let mut cat = Cat::new(7);
        cat.stroke();
        assert_eq!(cat.action, Action::Purr);
        for _ in 0..3 * SECOND {
            cat.step(87);
        }
        assert!(cat.action != Action::Purr && cat.hearts == 0);
        cat.begin(Action::Sleep, 100);
        cat.stroke();
        assert!(cat.action == Action::Sleep && cat.hearts > 0);
    }
}
