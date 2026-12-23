//! What the pets below the dial pad have in common: pictures made of letters, one per dot,
//! the time that passes for a pet, and how it gets onto the screen.

use std::collections::HashSet;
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
/// Parts of a step: things that move by up to six dots in it pass each of them after the same time.
const PARTS: i32 = 60;
/// Steps per second, to give durations.
pub const SECOND: u32 = 8;
/// Steps until the last heart has risen after the pet was stroked.
const HEARTS: u32 = 3 * SECOND;
/// A pet whose dots would have to be smaller than this to fit is not shown.
const SMALLEST: f32 = 1.4;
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

    /// The dot at this place; outside there are only empty ones.
    fn get(&self, x: i32, y: i32) -> u8 {
        if (0..self.width).contains(&x) && (0..self.height).contains(&y) { self.dots[(y * self.width + x) as usize] } else { b'.' }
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

    /// Draws something round after so many quarter turns to the right.
    pub fn rolled(&mut self, sprite: Sprite, x: i32, y: i32, quarters: i32) {
        let last = sprite.len() as i32 - 1;
        for (row, line) in (0..).zip(sprite) {
            for (column, dot) in (0..).zip(line.bytes()) {
                let (right, down) = (0..quarters.rem_euclid(4)).fold((column, row), |(right, down), _| (last - down, right));
                self.set(x + right, y + down, dot);
            }
        }
    }

    /// Draws a leg from the lower edge of the body, at the height `hip`, down to the floor. It
    /// swings at the hip, see `stride` for where the paw is. The first line of the picture is the
    /// hip and the last two are the paw; of those between it takes as many as there is room for.
    pub fn leg(&mut self, leg: Sprite, x: i32, hip: i32, (swing, lift): (i32, i32)) {
        let sole = self.height - 1 - lift;
        for y in hip..=sole {
            let line = if y == hip { leg[0] } else { leg[leg.len() - 1 - (sole - y) as usize] };
            let slant = ((y - hip) as f32 / (sole - 1 - hip).max(1) as f32).min(1.0);
            self.draw(&[line], x + (swing as f32 * slant).round() as i32, y);
        }
    }

    /// Draws a pet that stands on its four legs, without head and tail. `y` is the height of its
    /// back, which falls to the front by one dot every so many columns.
    pub fn on_legs(&mut self, figure: &Figure, x: i32, y: i32, every: i32, gait: Gait) {
        let hip = |column: i32| y + figure.body.len() as i32 - 1 + column / every;
        // The legs on the far side begin behind the body, those on this side at its outline.
        self.leg(figure.far_leg, x + 3, hip(3) - 1, gait.far_hind);
        self.leg(figure.far_leg, x + 12, hip(12) - 1, gait.far_front);
        self.slanted(figure.body, x, y, every);
        self.leg(figure.leg, x + 1, hip(1), gait.hind);
        self.leg(figure.leg, x + 10, hip(10), gait.front);
    }

    /// All places, line by line.
    fn places(&self) -> impl Iterator<Item = (i32, i32)> + use<> {
        let width = self.width;
        (0..self.height).flat_map(move |y| (0..width).map(move |x| (x, y)))
    }

    /// The empty places that hang together with those around the picture.
    fn page(&self) -> HashSet<(i32, i32)> {
        let (mut found, mut next) = (HashSet::new(), vec![(-1, -1)]);
        while let Some((x, y)) = next.pop() {
            let near = (-1..=self.width).contains(&x) && (-1..=self.height).contains(&y);
            if near && self.get(x, y) == b'.' && found.insert((x, y)) {
                next.extend(beside((x, y)));
            }
        }
        found
    }

    /// Fills what stays open between the parts of a pet, as where its legs cross: the page would
    /// shine through. A dot of fur all by itself seems to be a gap as well.
    fn close(&mut self) {
        let page = self.page();
        for (x, y) in self.places() {
            if self.get(x, y) == b'.' && !page.contains(&(x, y)) {
                self.set(x, y, b'#');
            }
        }
        for (x, y) in self.places() {
            if beside((x, y)).iter().all(|(x, y)| self.get(*x, *y) == b'#') {
                self.set(x, y, b'#');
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

/// The places above, to the left, to the right and below.
fn beside((x, y): (i32, i32)) -> [(i32, i32); 4] {
    [(x, y - 1), (x - 1, y), (x + 1, y), (x, y + 1)]
}

/// What a pet is made of that stands on its legs, seen from the side: the body, a leg on this
/// side and one on the far side.
pub struct Figure {
    pub body: Sprite,
    pub leg: Sprite,
    pub far_leg: Sprite,
}

/// How far each paw is in front of its hip, and how far above the floor.
#[derive(Debug, Clone, Copy, Default)]
pub struct Gait {
    pub hind: (i32, i32),
    pub far_hind: (i32, i32),
    pub front: (i32, i32),
    pub far_front: (i32, i32),
    /// How much lower than usual the body is.
    pub low: i32,
}

impl Gait {
    /// The legs go crosswise. The body is low while they are apart.
    pub fn walk(way: i32, reach: i32) -> Gait {
        let (one, other) = (stride(way, reach), stride(way + 2 * reach, reach));
        Gait { hind: other, far_hind: one, front: one, far_front: other, low: i32::from(way.rem_euclid(2 * reach) < reach) }
    }

    /// The front legs reach out together, then the hind legs, each time the far one a little
    /// later. The body is low for half of the time, while the paws pass below it.
    pub fn gallop(way: i32, reach: i32) -> Gait {
        let at = |way| stride(way, reach);
        let hind = way + 2 * reach;
        let low = (way - (reach + 1) / 2).rem_euclid(2 * reach) < reach;
        Gait { hind: at(hind), far_hind: at(hind - 2), front: at(way), far_front: at(way - 2), low: i32::from(low) }
    }
}

/// Where a paw is after so many dots of the way: how far in front of the hip, at most `reach`,
/// and how far above the floor. On the floor it keeps its place while the body moves on.
fn stride(way: i32, reach: i32) -> (i32, i32) {
    let way = way.rem_euclid(4 * reach);
    if way < 2 * reach { (way - reach, i32::from(way > 0)) } else { (3 * reach - way, 0) }
}

/// A ball: where its middle is, how high above the floor it is and how far it rolls in a step.
#[derive(Debug, Clone, Copy)]
pub struct Ball {
    pub x: i32,
    pub height: i32,
    pub speed: i32,
    /// Where it was a step ago, and how high.
    before: (i32, i32),
    /// Nobody plays with it any more: it rolls out of the area.
    leaves: bool,
}

impl Ball {
    pub fn lying(x: i32) -> Ball {
        Ball { x, height: 0, speed: 0, before: (x, 0), leaves: false }
    }

    /// Comes rolling in from the end that is farther away from this place.
    pub fn thrown(x: i32, width: i32) -> Ball {
        let (x, speed) = if x > width / 2 { (-4, 3) } else { (width + 3, -3) };
        Ball { speed, ..Ball::lying(x) }
    }

    /// Rolls on from now on until it is out of sight: away from the pet at this place, if it lies
    /// still or bumps into it.
    pub fn leave(&mut self, from: i32) {
        let left = if self.speed == 0 || (self.x - from).abs() < 13 { self.x < from } else { self.speed < 0 };
        (self.leaves, self.speed) = (true, if left { -3 } else { 3 });
    }

    /// The ball one step later, if it is still to be seen. It comes back from the ends and gets
    /// slower, at every fourth `age`.
    fn roll(mut self, width: i32, age: u32) -> Option<Ball> {
        self.before = (self.x, self.height);
        self.x += self.speed;
        if self.leaves {
            // It is gone only when nothing of it is left to be seen.
            let seen = (-3..width + 3).contains(&self.before.0);
            self.x = self.x.clamp(-4, width + 3);
            return seen.then_some(self);
        }
        if self.speed < 0 && self.x <= 4 || self.speed > 0 && self.x >= width - 5 {
            self.x = self.x.clamp(4, (width - 5).max(4));
            self.speed = -self.speed;
        }
        if age.is_multiple_of(4) {
            self.speed -= self.speed.signum();
        }
        Some(self)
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
    /// Where the head was then.
    from: (i32, i32),
    /// Dots it has walked in its life, for its legs: they go on in step in the next action.
    pub walked: i32,
    /// Where it was a step ago, and how many dots it had walked.
    before: (i32, i32),
    /// How much of the last step is shown, in `PARTS`.
    part: i32,
    /// The ball it plays with, or that rolls away.
    pub ball: Option<Ball>,
    /// Steps for which it is still turning round, and seen from the front.
    pub turning: u32,
    /// Steps for which hearts still rise.
    pub hearts: u32,
    /// Steps from one picture to the next.
    pub pace: u32,
    /// How large its dots are on the screen, once it has been shown.
    dot: f32,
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
        Life { x: 3 * MARGIN, left: false, age: 0, lasts: 3 * SECOND, from: (16, 1), walked: 0, before: (3 * MARGIN, 0), part: PARTS, ball: None, turning: 0, hearts: 0, pace: 1, dot: 0.0, clock: None, seed: seed | 1 }
    }

    /// A number from 0 up to, but not including, this one.
    pub fn random(&mut self, below: u32) -> u32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        ((self.seed >> 32) % u64::from(below.max(1))) as u32
    }

    /// Any place it can go to; none if it is hardly worth getting up for.
    pub fn somewhere(&mut self, width: i32) -> Option<i32> {
        let to = MARGIN + self.random((width - 2 * MARGIN).max(1) as u32) as i32;
        ((to - self.x).abs() >= 12).then_some(to)
    }

    /// Another action begins, and ends after so many steps if it does not by itself. `head` is
    /// where the head is so far.
    pub fn begin(&mut self, lasts: u32, head: (i32, i32)) {
        (self.age, self.lasts, self.from, self.turning) = (0, lasts, head, 0);
    }

    /// Where the head is that belongs at this place now: it takes a few steps to get there.
    pub fn head(&self, (x, y): (i32, i32)) -> (i32, i32) {
        let way = 3 * (self.age.min(SECOND) as i32 + 1);
        (x.clamp(self.from.0 - way, self.from.0 + way), y.clamp(self.from.1 - way, self.from.1 + way))
    }

    /// One step passes.
    pub fn pass(&mut self, width: i32) {
        self.age += 1;
        self.hearts = self.hearts.saturating_sub(1);
        self.turning = self.turning.saturating_sub(1);
        self.before = (self.x, self.walked);
        self.ball = self.ball.and_then(|ball| ball.roll(width, self.age));
    }

    /// It was stroked: hearts rise, unless some do already.
    pub fn love(&mut self) {
        if self.hearts == 0 {
            self.hearts = HEARTS;
        }
    }

    /// Its dots have this size from now on. It stays where it is on the screen, and so does the
    /// ball.
    fn resize(&mut self, dot: f32, width: i32) {
        let scale = std::mem::replace(&mut self.dot, dot) / dot;
        if scale == 0.0 || scale == 1.0 {
            return;
        }
        let place = |x: i32| (x as f32 * scale).round() as i32;
        self.x = place(self.x).clamp(MARGIN, (width - MARGIN).max(MARGIN));
        self.before.0 = self.x;
        if let Some(ball) = &mut self.ball {
            ball.x = place(ball.x);
            ball.before.0 = ball.x;
        }
    }

    /// Where something is that has moved from one place to another in the last step, as much of
    /// which is shown: it goes dot by dot, the first of them at once.
    pub fn between(&self, before: i32, now: i32) -> i32 {
        let way = now - before;
        before + way.signum() * (way.abs() * self.part / PARTS + 1).min(way.abs())
    }

    /// Shows only this part of the last step, as if it was still on its way.
    fn hold_back(&mut self, part: i32) {
        self.part = part;
        (self.x, self.walked) = (self.between(self.before.0, self.x), self.between(self.before.1, self.walked));
        if let Some(mut ball) = self.ball {
            (ball.x, ball.height) = (self.between(ball.before.0, ball.x), self.between(ball.before.1, ball.height));
            self.ball = Some(ball);
        }
    }

    /// After which part of the step the next dot is due, if something else moves by so many.
    fn due(&self, part: i32, others: i32) -> i32 {
        let (x, height) = self.ball.map_or((0, 0), |ball| (ball.x - ball.before.0, ball.height - ball.before.1));
        let ways = [self.x - self.before.0, x, height, others].map(|way| way.abs().max(1));
        ways.into_iter().map(|way| (way * part / PARTS + 1) * PARTS / way).min().unwrap_or(PARTS)
    }

    /// Looks to this side. If it has to turn round for that, it takes a picture to do so.
    pub fn face(&mut self, left: bool) {
        if self.left != left {
            (self.left, self.turning) = (left, self.pace);
        }
    }

    /// Goes towards a place, at most this many dots. Returns whether it was there already: the
    /// last ones are to be seen before it does something else.
    pub fn approach(&mut self, to: i32, dots: i32, width: i32) -> bool {
        let to = to.clamp(MARGIN, (width - MARGIN).max(MARGIN));
        let there = self.x == to;
        if !there {
            self.face(to < self.x);
        }
        if self.turning == 0 {
            let way = (to - self.x).clamp(-dots, dots);
            self.x += way;
            self.walked += way.abs();
        }
        there
    }

    /// Pictures since its action began. What changes quickly does so with each of them: in steps
    /// it would seem to stand still where only every second one is shown.
    pub fn beat(&self) -> i32 {
        (self.age / self.pace) as i32
    }

    /// The way it has run, for its legs. For the same reason they go slower with fewer pictures.
    pub fn run(&self) -> i32 {
        self.walked / self.pace as i32
    }

    /// Whether it has not moved in the last step.
    pub fn stands(&self) -> bool {
        self.x == self.before.0
    }

    /// Where something of this width is to be drawn that belongs at this column of its field.
    pub fn place(&self, column: i32, width: i32) -> i32 {
        self.x - MARGIN + if self.left { POSE.0 - column - width } else { column }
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
    /// By how many dots at most something around it moves in a step, apart from the ball.
    fn flies(&self) -> i32 {
        0
    }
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
    /// fewer pictures, and sleeps without any while nobody looks after it. Returns whether there is
    /// room for it.
    fn show(&mut self, ui: &egui::Ui, area: egui::Rect, click: Option<egui::Pos2>, ringing: bool, software: bool) -> bool {
        // Larger where there is room, with some of it above the pet, and always in whole pixels
        // of the screen. All of the pet has to fit, or its ears would be cut off.
        let ppp = ui.ctx().pixels_per_point();
        let fits = |rows: i32| (area.height() * ppp / rows as f32).floor();
        let size = fits(POSE.1 + 3).max(fits(POSE.1).min((2.0 * ppp).round())).min((3.0 * ppp).round());
        let dot = size.max(1.0) / ppp;
        let (width, height) = ((area.width() / dot) as i32, ((area.height() / dot) as i32).max(POSE.1));
        let snap = |v: f32| (v * ppp).round() / ppp;
        let origin = egui::pos2(snap(area.left()), snap(area.bottom()) - height as f32 * dot);

        let (now, focused, idle) = ui.input(|i| {
            let mouse = &i.pointer;
            (i.time, i.focused, f64::from(mouse.time_since_last_movement().min(mouse.time_since_last_click())))
        });
        let pace = if software { 2 } else { 1 };
        let life = self.life_mut();
        life.resize(dot, width);
        let since = *life.clock.get_or_insert(now);
        let steps = ((now - since) / TICK / f64::from(pace)).floor().max(0.0) * f64::from(pace);
        (life.pace, life.clock) = (pace, Some(since + steps * TICK));
        // After a while out of sight it goes on from about where it was.
        for _ in 0..steps.min(f64::from(2 * SECOND)) as u32 {
            self.step(width);
        }
        let kept_up = self.hear(ringing, width);
        if size < SMALLEST * ppp {
            return false;
        }
        let alone = software && !kept_up && (!focused || idle > ALONE);
        if alone {
            self.nap();
        }
        let corner = egui::vec2((self.life().x - MARGIN) as f32, (height - POSE.1) as f32) * dot;
        let place = egui::Rect::from_min_size(origin + corner, egui::vec2(POSE.0 as f32, POSE.1 as f32) * dot);
        if click.is_some_and(|at| place.contains(at)) {
            self.stroke();
        }

        // What moves by several dots in a step does so one by one, where pictures cost nothing.
        let since = self.life().clock.unwrap_or(now);
        let part = if software { PARTS } else { ((now - since) / TICK * f64::from(PARTS)) as i32 };
        let mut shown = *self;
        shown.life_mut().hold_back(part);

        let (dark, palette) = (ui.visuals().dark_mode, Palette::of(ui));
        let scene = shown.scene(width, height);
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
            let due = self.life().due(part, self.flies());
            let steps = if due < PARTS { f64::from(due) / f64::from(PARTS) } else { f64::from(self.unchanged(width, height).next_multiple_of(pace)) };
            let wait = since + steps * TICK - now;
            ui.ctx().request_repaint_after(Duration::from_secs_f64(wait.max(0.01)));
        }
        true
    }

    /// Sleeps until it is no longer alone; time does not pass for it.
    fn nap(&mut self) {
        self.doze();
        let life = self.life_mut();
        // It has lain down, and the next step ends it.
        (life.age, life.lasts) = (SECOND, 0);
        (life.hearts, life.clock) = (0, None);
        // The ball must not hang in the air until then.
        if let Some(ball) = &mut life.ball {
            ball.height = 0;
        }
    }

    /// After how many steps there is something new to see.
    fn unchanged(&self, width: i32, height: i32) -> u32 {
        let life = self.life();
        if self.moves() || life.hearts > 0 || life.turning > 0 {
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

    /// The pet as it is shown: without gaps between its parts.
    fn whole(&self) -> Canvas {
        let mut pose = self.pose();
        pose.close();
        pose
    }

    /// Everything there is to see in an area of this many dots.
    fn scene(&self, width: i32, height: i32) -> Canvas {
        let mut c = Canvas::new(width, height);
        let (life, top) = (self.life(), height - POSE.1);
        if life.hearts > 0 {
            // One heart after the other rises behind it.
            for (index, column) in (0..).zip([1, 7, 4]) {
                let rise = (HEARTS - life.hearts) as i32 - 6 * index;
                if (0..12).contains(&rise) {
                    c.draw(HEART, life.place(column, 3), top + 11 - rise);
                }
            }
        }
        c.stamp(&self.whole(), life.x - MARGIN, top, life.left);
        self.surroundings(&mut c, top);
        // Z after Z rises above it while it sleeps, in turn with its breath.
        let rise = ((life.age + SECOND / 2) / SECOND % 5) as i32;
        if self.sleeps() && rise > 0 {
            c.draw(SNORE, life.place(23 + rise / 2, 4), top + 4 - rise);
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
        b'w' if dark => rgb(255, 240, 216),
        // A little darker on a light page, which would seem to show through otherwise.
        b'w' => rgb(255, 230, 192),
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
        b'Y' => rgb(218, 232, 110),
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
    pub fn check(sprites: &[Sprite]) {
        for sprite in sprites {
            for line in *sprite {
                assert_eq!(line.len(), sprite[0].len(), "{line}");
                assert!(line.bytes().all(|dot| dot == b'.' || colour(dot, false, [Color32::GRAY; 2]).is_some()), "{line}");
            }
        }
    }

    /// A pet has to be whole: there is an outline around all of its fur, the page does not shine
    /// through anywhere, no dot of fur is all by itself, and nothing has come off.
    fn is_whole(pose: &Canvas) -> bool {
        let page = pose.page();
        let (free, taken): (Vec<_>, Vec<_>) = pose.places().partition(|(x, y)| pose.get(*x, *y) == b'.');
        // All that hangs together with the first dot, over corners as well.
        let (mut one, mut next) = (HashSet::new(), vec![taken[0]]);
        while let Some((x, y)) = next.pop() {
            if pose.get(x, y) != b'.' && one.insert((x, y)) {
                next.extend((-1..=1).flat_map(|down| (-1..=1).map(move |right| (x + right, y + down))));
            }
        }
        // A nose, a mouth and a ball need no outline.
        let ends = |(x, y)| b"#nrpyY".contains(&pose.get(x, y));
        let closed = |at: &(i32, i32)| ends(*at) || !beside(*at).iter().any(|at| page.contains(at));
        let alone = |at: &(i32, i32)| !ends(*at) && beside(*at).iter().all(|(x, y)| pose.get(*x, *y) == b'#');
        free.iter().all(|at| page.contains(at)) && taken.iter().all(|at| closed(at) && !alone(at)) && one.len() == taken.len()
    }

    /// How long the longest gap between its parts is before they are filled.
    fn gap(pose: &Canvas) -> usize {
        let page = pose.page();
        let gaps: HashSet<_> = pose.places().filter(|(x, y)| pose.get(*x, *y) == b'.' && !page.contains(&(*x, *y))).collect();
        gaps.iter().map(|at| 1 + beside(*at).iter().filter(|at| gaps.contains(at)).count()).max().unwrap_or(0)
    }

    /// The parts of its last step after which a graphics card shows another picture.
    pub fn parts(pet: &impl Pet) -> Vec<i32> {
        std::iter::successors(Some(0), |part| Some(pet.life().due(*part, pet.flies())).filter(|part| *part < PARTS)).collect()
    }

    /// Where on the floor the paws stand: the left ends of their soles.
    fn soles(life: &Life, pose: &Canvas) -> HashSet<i32> {
        let floor = pose.height - 1;
        let begins = |x: &i32| pose.get(*x, floor) == b'#' && pose.get(*x - if life.left { -1 } else { 1 }, floor) != b'#';
        (0..pose.width).filter(begins).map(|x| life.place(x, 1)).collect()
    }

    /// Whether it has all four paws on the floor.
    pub fn stands_firmly(pose: &Canvas) -> bool {
        (0..pose.width).filter(|x| pose.get(*x, pose.height - 1) == b'#').count() == 8
    }

    /// Lets a pet live for half an hour, with all steps shown and with every second one, as
    /// without a graphics card. Checks each picture of it and shows it to `each`.
    pub fn live<P: Pet>(pet: P, width: i32, mut each: impl FnMut(&mut P)) {
        for pace in [1, 2] {
            let mut pet = pet;
            pet.life_mut().pace = pace;
            let mut seen = HashSet::new();
            let (mut last, mut stood, mut walked) = (*pet.life(), HashSet::new(), false);
            for _ in 0..30 * 60 * SECOND / pace {
                (0..pace).for_each(|_| pet.step(width));
                let before = *pet.life();
                each(&mut pet);
                let disturbed = (pet.life().age, pet.life().lasts) != (before.age, before.lasts);
                // With a graphics card there are pictures on the way as well.
                for part in if pace == 1 { parts(&pet) } else { vec![PARTS] } {
                    let mut shown = pet;
                    shown.life_mut().hold_back(part);
                    let pose = shown.whole();
                    if seen.insert(pose.dots.clone()) {
                        assert!(gap(&shown.pose()) < 3, "too large to be filled: {:?}", shown.life());
                        let lines: Vec<_> = pose.dots.chunks(pose.width as usize).map(String::from_utf8_lossy).collect();
                        assert!(is_whole(&pose), "{:?}\n{}", shown.life(), lines.join("\n"));
                    }
                    let life = *shown.life();
                    assert!((MARGIN..=width - MARGIN).contains(&life.x), "{}", life.x);
                    assert!(life.turning == 0 || life.x == life.before.0 || disturbed, "it turns round on the spot: {life:?}");
                    assert!(life.left == last.left || life.turning > 0 || disturbed, "it is seen from the front while it turns round: {life:?} after {last:?}");
                    // They show pet and ball dot by dot, and it comes to a stop before it does
                    // something else.
                    if pace == 1 {
                        assert!(life.age > 0 || life.x == last.x || disturbed, "{life:?} after {last:?}");
                        let balls = life.ball.zip(last.ball).map_or([0; 2], |(ball, last)| [ball.x - last.x, ball.height - last.height]);
                        assert!([life.x - last.x, balls[0], balls[1]].iter().all(|way| way.abs() < 2), "{life:?} after {last:?}");
                    }
                    // While it walks a paw at least stays where it is.
                    let (stands, walks) = (soles(&life, &pose), life.x != last.x && life.age > 0);
                    assert!(pace == 2 || !walks || !walked || !stands.is_disjoint(&stood), "{stands:?} after {stood:?}: {life:?}");
                    (last, stood, walked) = (life, stands, walks);
                }
            }
        }
    }

    /// While the window waits for the next picture there must be nothing new to see.
    pub fn check_waits<P: Pet>(mut pet: P) {
        for _ in 0..500 {
            let (steps, now) = (pet.unchanged(87, 22), pet.scene(87, 22).dots);
            for step in 1..steps {
                pet.step(87);
                assert!(pet.scene(87, 22).dots == now, "step {step} of {steps}: {:?}", pet.life());
            }
            pet.step(87);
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

    /// Clicks on the middle of a pet without a graphics card, without moving the mouse.
    pub fn click(ctx: &egui::Context, pet: &mut impl Pet, time: f64) {
        let area = egui::Rect::from_min_size(egui::pos2(0.0, 100.0), egui::vec2(262.0, 62.0));
        let at = egui::pos2((pet.life().x as f32 + 0.5) * 3.0, area.bottom() - 10.0);
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        let input = egui::RawInput { time: Some(time), focused: true, events: vec![button(true), button(false)], ..Default::default() };
        ctx.run_ui(input, |ui| assert!(pet.show(ui, area, Some(at), false, true))).textures_delta.clear();
    }

    /// How many rows of dots are drawn of a pet in an area of this height. They are whole pixels
    /// of the screen, all of the same size, and none lies outside the area.
    pub fn rows_drawn(ctx: &egui::Context, pet: &mut impl Pet, height: f32) -> usize {
        let area = egui::Rect::from_min_size(egui::pos2(0.0, 100.0), egui::vec2(262.0, height));
        let mut seen = false;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| seen = pet.show(ui, area, None, false, false));
        output.textures_delta.clear();
        let ppp = output.pixels_per_point;
        let mut rows = HashSet::new();
        for clipped in output.shapes {
            let egui::Shape::Mesh(mesh) = clipped.shape else { continue };
            for corners in mesh.vertices.chunks(4) {
                let (top, bottom) = (corners[0].pos.y * ppp, corners[3].pos.y * ppp);
                for edge in [top, bottom, corners[0].pos.x * ppp, corners[3].pos.x * ppp] {
                    assert!((edge - edge.round()).abs() < 0.01, "{edge} at {ppp}");
                }
                assert!(top > area.top() * ppp - 1.0 && bottom < area.bottom() * ppp + 1.0, "{top} to {bottom} at {ppp}");
                rows.insert((top.round() as i32, (bottom - top).round() as i32));
            }
        }
        let sizes: HashSet<i32> = rows.iter().map(|(_, size)| *size).collect();
        assert!(sizes.len() < 2 && seen != rows.is_empty(), "{sizes:?}, seen: {seen}");
        rows.len()
    }

    #[test]
    fn common_pictures_are_rectangles_of_known_dots() {
        check(&[HEART, SNORE]);
    }

    #[test]
    fn paws_on_the_floor_keep_their_place() {
        let paws = |gait: Gait| [gait.hind, gait.far_hind, gait.front, gait.far_front];
        for (gait, reach) in [(Gait::walk as fn(i32, i32) -> Gait, 1), (Gait::walk, 2), (Gait::gallop, 2), (Gait::gallop, 3)] {
            // The body goes up and down evenly.
            let low = (0..2 * reach).map(|way| gait(way, reach).low).collect::<Vec<_>>();
            assert!(low.iter().sum::<i32>() == reach && (0..2 * reach).all(|way| gait(way + 2 * reach, reach).low == low[way as usize]), "{low:?}");
            for way in 0..8 * reach {
                let (now, next) = (paws(gait(way, reach)), paws(gait(way + 1, reach)));
                for ((swing, lift), (then, lifted)) in now.into_iter().zip(next) {
                    assert!(lift + lifted > 0 || way + swing == way + 1 + then, "from {swing} to {then} at {way}");
                    assert!((then - swing).abs() <= 1 && swing.abs() <= reach);
                }
                assert!(now.iter().any(|(_, lift)| *lift == 0), "in the air at {way}");
            }
        }
    }

    #[test]
    fn a_ball_rolls_in_and_out() {
        for x in [20, 60] {
            let mut ball = Ball::thrown(x, 87);
            assert!(!(-2..87 + 2).contains(&ball.x), "nothing is to be seen of it at first");
            for age in 1..60 {
                let before = ball.x;
                ball = ball.roll(87, age).unwrap();
                assert!((ball.x - before).abs() <= 3 && (age < 4 || (4..=82).contains(&ball.x)));
            }
            assert_eq!(ball.speed, 0);
            ball.leave(x);
            let mut last = ball;
            while let Some(next) = last.roll(87, 1) {
                last = next;
            }
            assert!(last.x == -4 || last.x == 87 + 3, "nothing is to be seen of it at last, but it is at {}", last.x);
        }
        // One that rolls towards the pet turns round only where it bumps into it.
        for (x, left) in [(70, true), (50, false)] {
            let mut ball = Ball { speed: -2, ..Ball::lying(x) };
            ball.leave(40);
            assert_eq!(ball.speed < 0, left, "at {x}");
        }
    }

    #[test]
    fn everything_moves_dot_by_dot_in_equal_times() {
        let mut life = Life::new(7);
        (life.x, life.walked) = (life.before.0 + 2, 2);
        life.ball = Some(Ball { x: 45, height: 3, ..Ball::lying(50) });
        let places = |part| {
            let mut shown = life;
            shown.hold_back(part);
            (shown.x - life.before.0, shown.ball.map(|ball| (50 - ball.x, ball.height)))
        };
        // Two dots of the pet, five of the ball to the left, and three up.
        assert_eq!(std::iter::successors(Some(0), |part| Some(life.due(*part, 0))).take(8).collect::<Vec<_>>(), [0, 12, 20, 24, 30, 36, 40, 48]);
        assert_eq!([0, 12, 20, 24, 30, 36, 40, 48].map(places), [(1, 1, 1), (1, 2, 1), (1, 2, 2), (1, 3, 2), (2, 3, 2), (2, 4, 2), (2, 4, 3), (2, 5, 3)].map(|(x, way, height)| (x, Some((way, height)))));
        assert_eq!((life.due(48, 0), places(PARTS)), (PARTS, (2, Some((5, 3)))));
    }
}
