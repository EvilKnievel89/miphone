//! A dog in pixels that lives below the dial pad, if the user lets it. It fetches the ball, digs
//! for bones, sniffs about, scratches itself and chases its tail; a click on it makes it give
//! its paw. While a call rings it barks, to be seen only.

use miphone::lang;

use crate::pet::{Ball, Canvas, Life, MARGIN, POSE, Pet, SECOND, Sprite};

/// The head from the side.
const HEAD: Sprite = &[
    "..######.....",
    ".#bbbbbb#....",
    "#hhbbbbbb###.",
    "#hhhbbebbwwnn",
    "#hhhbbbbwwwnn",
    "#hhhbbbwwwww#",
    "#hhh#wwwwww#.",
    ".###.######..",
];
/// The eye when it is closed, and where in the head it is.
const CLOSED: (i32, i32, [&str; 2]) = (5, 3, ["bb", "##"]);
const BARKING: Sprite = &[
    "..######..##.",
    ".#bbbbbb##wnn",
    "#hhbbebbbwwnn",
    "#hhhbbbbwwww#",
    "#hhhbbbww###.",
    "#hhhbbwrr#...",
    "#hhh#wwwpp##.",
    ".###.#wwwww#.",
    "......#####..",
];
/// The body from the side, without legs.
const BODY: Sprite = &[
    "..##############.",
    ".#bsssssssssbbbb#",
    "#bbsssssssssbbbw#",
    "#bbbssssssssbbww#",
    "#bbbbbbbbbbbbwww#",
    "#bbbb###wwwwwww#.",
    ".####...#######..",
];
const LEG: Sprite = &[".bb.", "#bb#", "#ww#", "#ww#", ".##."];
const FAR_LEG: Sprite = &[".hh.", "#hh#", "#hh#", "#ww#", ".##."];
const TAILS: [Sprite; 2] = [
    &[".##...", "#ww#..", "#wb#..", ".#bb#.", ".#bb#.", "..#bbb", "...#bb"],
    &["......", "......", ".##...", "#ww##.", ".#bbb#", "..##bb", "....bb"],
];
/// Sitting, from the side, below the head.
const SITTING: Sprite = &[
    "........#sbbbbww#.",
    "......##ssbbbbww#.",
    ".....#ssssbbbwww#.",
    "....#sssssbbbwww#.",
    "...#ssssssbbbww#..",
    "..#bbbbsbb#bbb#...",
    ".#bbbbbbbb#bbb#...",
    ".#bbbbbww##www#...",
    "..#############...",
];
const SITTING_TAILS: [Sprite; 2] = [
    &["......", "......", ".##...", "#wbb##", "#wbbbb", ".#####"],
    &[".##...", "#ww#..", "#wbb#.", ".#bbb#", "..#bbb", "...###"],
];
/// A front paw held out.
const PAW: Sprite = &["bbb###.", "bbbbww#", "bbbbww#", "######."];
/// A hind leg that reaches the ear.
const SCRATCHING: Sprite = &["..###.", ".#www#", ".#bb#.", "#bbb#.", "#bb#..", "#bbb#.", "#bbbb#"];
/// Lying on the belly.
const LYING: Sprite = &[
    "...###########.....",
    "..#bsssssssssb##...",
    ".#bbsssssssssbbb#..",
    "#bbbssssssssbbbbb#.",
    "#bbbbbbbbbbbbbbbbb#",
    "#bbwwwwbbbbbbwwwww#",
    ".#################.",
];
const BONE: Sprite = &[".##...##.", "#ww###ww#", "#wwwwwww#", "#ww###ww#", ".##...##."];
/// The earth it has dug up.
const HEAP: Sprite = &["...mm...", ".mmmmmm.", "mmmmmmmm"];
const BALL: [Sprite; 2] = [&[".yyy.", "yyyYy", "yyYyy", "yYyyy", ".yyy."], &[".yyy.", "yYyyy", "yyYyy", "yyyYy", ".yyy."]];
const WUFF: Sprite = &["Z...Z.Z..Z.ZZZ.ZZZ.Z", "Z...Z.Z..Z.Z...Z...Z", "Z.Z.Z.Z..Z.ZZ..ZZ..Z", "ZZ.ZZ.Z..Z.Z...Z....", "Z...Z..ZZ..Z...Z...Z"];
const WOOF: Sprite = &["Z...Z..ZZ...ZZ..ZZZ.Z", "Z...Z.Z..Z.Z..Z.Z...Z", "Z.Z.Z.Z..Z.Z..Z.ZZ..Z", "ZZ.ZZ.Z..Z.Z..Z.Z....", "Z...Z..ZZ...ZZ..Z...Z"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Walk { to: i32 },
    /// Follows a trail, with the nose on the floor.
    Sniff { to: i32 },
    Sit,
    Scratch,
    Sleep,
    Shake,
    /// Runs after the ball, then takes it to this place.
    Fetch { home: Option<i32> },
    Dig,
    /// Has the bone it has dug up.
    Gnaw,
    ChaseTail,
    GivePaw,
    Bark,
}

#[derive(Debug, Clone, Copy)]
pub struct Dog {
    life: Life,
    action: Action,
    ball: Option<Ball>,
}

impl Default for Dog {
    fn default() -> Dog {
        Dog::new(Life::default())
    }
}

impl Dog {
    fn new(life: Life) -> Dog {
        Dog { life, action: Action::Sit, ball: None }
    }

    fn begin(&mut self, action: Action, lasts: u32) {
        (self.action, self.life.age, self.life.lasts) = (action, 0, lasts);
        self.ball = None;
    }

    /// Chooses what comes next.
    fn go_on(&mut self, width: i32) {
        match self.action {
            Action::Sleep => return self.begin(Action::Shake, 3 * SECOND / 2),
            Action::Dig => return self.begin(Action::Gnaw, 8 * SECOND),
            Action::Fetch { .. } => return self.begin(Action::Sit, 4 * SECOND),
            _ => {}
        }
        let life = &mut self.life;
        let (action, lasts) = loop {
            let (action, lasts) = match life.random(13) {
                0 | 1 => (Action::Sit, 3 * SECOND + life.random(5 * SECOND)),
                2 => (Action::Scratch, 2 * SECOND + life.random(2 * SECOND)),
                3 | 4 => (Action::Sniff { to: life.somewhere(width) }, 60 * SECOND),
                5 => (Action::Sleep, 12 * SECOND + life.random(12 * SECOND)),
                6..=8 => (Action::Fetch { home: None }, 20 * SECOND),
                9 => (Action::Dig, 4 * SECOND + life.random(2 * SECOND)),
                10 => (Action::ChaseTail, 2 * SECOND + life.random(2 * SECOND)),
                _ => (Action::Walk { to: life.somewhere(width) }, 60 * SECOND),
            };
            if std::mem::discriminant(&action) != std::mem::discriminant(&self.action) {
                break (action, lasts);
            }
        };
        self.begin(action, lasts);
        if let Action::Fetch { .. } = action {
            self.ball = Some(Ball::thrown(self.life.x, width));
        }
    }

    /// Whether the mouth is open for a bark: two of them, then a breath.
    fn barks_now(&self) -> bool {
        self.action == Action::Bark && matches!(self.life.age % 14, 0..=2 | 5..=7)
    }

    #[cfg(test)]
    pub fn barks(&self) -> bool {
        self.action == Action::Bark
    }

    #[cfg(test)]
    pub fn gives_paw(&self) -> bool {
        self.action == Action::GivePaw
    }
}

fn head(c: &mut Canvas, x: i32, y: i32, awake: bool) {
    c.draw(HEAD, x, y);
    if !awake {
        c.draw(&CLOSED.2, x + CLOSED.0, y + CLOSED.1);
    }
}

/// The tongue hangs out of the mouth of the head drawn at this place.
fn tongue(c: &mut Canvas, x: i32, y: i32, long: bool) {
    c.draw(if long { &["pp", "pp", "pp"] } else { &["pp", "pp"] }, x + 8, y + 6);
}

impl Pet for Dog {
    fn life(&self) -> &Life {
        &self.life
    }

    fn life_mut(&mut self) -> &mut Life {
        &mut self.life
    }

    fn step(&mut self, width: i32) {
        self.life.age += 1;
        self.life.hearts = self.life.hearts.saturating_sub(1);
        let age = self.life.age;
        let mut done = age >= self.life.lasts;
        match self.action {
            Action::Walk { to } => done |= self.life.approach(to, 1 + (age % 2) as i32, width),
            // Slowly, and now and then something smells so good that it stops.
            Action::Sniff { to } => done |= self.life.approach(to, i32::from(age % 2 == 0 && age % 32 < 22), width),
            Action::Fetch { home: Some(home) } => done |= self.life.approach(home, 2, width),
            Action::Fetch { home: None } => {
                if let Some(ball) = &mut self.ball {
                    ball.roll(width, age);
                    let way = ball.x - self.life.x;
                    if way.abs() > 13 {
                        self.life.approach(ball.x - way.signum() * 13, 3, width);
                    } else {
                        self.ball = None;
                        let home = if self.life.x > width / 2 { MARGIN + 4 } else { width - MARGIN - 4 };
                        self.action = Action::Fetch { home: Some(home) };
                    }
                }
            }
            Action::ChaseTail if age.is_multiple_of(3) => self.life.left = !self.life.left,
            _ => {}
        }
        self.life.x = self.life.x.clamp(MARGIN, (width - MARGIN).max(MARGIN));
        if done {
            self.go_on(width);
        }
    }

    /// It was stroked. A sleeping dog sleeps on, and a barking one has other things to do.
    fn stroke(&mut self) {
        self.life.hearts = 3 * SECOND;
        if !matches!(self.action, Action::Sleep | Action::Bark) {
            self.begin(Action::GivePaw, 3 * SECOND);
        }
    }

    fn doze(&mut self) {
        if self.action != Action::Sleep {
            self.begin(Action::Sleep, 0);
        }
    }

    /// A call that rings wakes it up and lets it bark until somebody has taken care of it.
    fn hear(&mut self, ringing: bool, width: i32) -> bool {
        if ringing && self.action != Action::Bark {
            self.begin(Action::Bark, u32::MAX);
            // To the side where there is room for what it says.
            self.life.left = self.life.x > width / 2;
        } else if !ringing && self.action == Action::Bark {
            self.begin(Action::Sit, 4 * SECOND);
        }
        ringing
    }

    fn sleeps(&self) -> bool {
        self.action == Action::Sleep
    }

    fn moves(&self) -> bool {
        matches!(self.action, Action::Walk { .. } | Action::Sniff { .. } | Action::Fetch { .. } | Action::ChaseTail)
    }

    fn pose(&self) -> Canvas {
        let mut c = Canvas::new(POSE.0, POSE.1);
        let age = self.life.age as i32;
        // A short blink every few seconds.
        let awake = age % 26 < 24;
        let fast_tail = (age / 2 % 2) as usize;
        match self.action {
            Action::Walk { .. } | Action::Fetch { .. } | Action::ChaseTail => {
                let phase = (age % 4) as usize;
                let (one, other) = ([-2, 0, 2, 0][phase], [2, 0, -2, 0][phase]);
                let (one_up, other_up) = (i32::from(phase == 1), i32::from(phase == 3));
                let bob = i32::from(phase % 2 == 1);
                c.draw(TAILS[fast_tail], 1, 3 + bob);
                c.draw(FAR_LEG, 8 + one, 12 - one_up);
                c.draw(FAR_LEG, 17 + other, 12 - other_up);
                c.draw(BODY, 5, 6 + bob);
                c.draw(LEG, 6 + other, 12 - other_up);
                c.draw(LEG, 15 + one, 12 - one_up);
                head(&mut c, 16, 1 + bob, awake);
                match self.action {
                    Action::Fetch { home: Some(_) } => c.draw(BALL[0], 24, 6 + bob),
                    Action::Fetch { home: None } => tongue(&mut c, 16, 1 + bob, true),
                    _ => {}
                }
            }
            Action::Sniff { .. } => {
                // The legs go only while it does; when it stands the nose works.
                let going = age % 32 < 22;
                let phase = if going { (age / 2 % 4) as usize } else { 1 };
                let swing = [-1, 0, 1, 0][phase];
                c.draw(TAILS[fast_tail], 1, 3);
                c.draw(FAR_LEG, 8 + swing, 12);
                c.draw(FAR_LEG, 16 - swing, 12);
                c.slanted(BODY, 5, 5, 8);
                c.draw(LEG, 6 - swing, 12);
                c.draw(LEG, 14 + swing, 12);
                head(&mut c, 17, 8 + if going { 0 } else { age / 2 % 2 }, true);
            }
            Action::Sit | Action::GivePaw => {
                let happy = self.action == Action::GivePaw;
                c.draw(SITTING_TAILS[if happy { (age % 2) as usize } else { (age / 3 % 2) as usize }], 1, 11);
                c.draw(SITTING, 5, 8);
                if happy {
                    c.draw(PAW, 18, 10 + age / 4 % 2);
                }
                head(&mut c, 12, 1, awake && !happy);
                tongue(&mut c, 12, 1, age / 3 % 2 == 1);
            }
            Action::Scratch => {
                c.draw(SITTING_TAILS[0], 1, 11);
                c.draw(SITTING, 5, 8);
                head(&mut c, 12, 2, false);
                let kick = age % 2;
                c.draw(SCRATCHING, 9 + kick, 5 + 2 * kick);
            }
            Action::Sleep => {
                c.draw(LYING, 2, 10);
                if age / 8 % 2 == 1 {
                    c.draw(&LYING[..4], 2, 9);
                }
                head(&mut c, 16, 9, false);
            }
            Action::Gnaw => {
                c.draw(SITTING_TAILS[(age / 4 % 2) as usize], 0, 10);
                c.draw(LYING, 2, 10);
                c.draw(BONE, 21, 12);
                head(&mut c, 14, 6 + age / 2 % 2, awake);
            }
            Action::Shake => {
                let jolt = age % 2;
                c.draw(TAILS[jolt as usize], 1, 3);
                c.draw(FAR_LEG, 8, 12);
                c.draw(FAR_LEG, 17, 12);
                c.draw(BODY, 4 + 2 * jolt, 6);
                c.draw(LEG, 6, 12);
                c.draw(LEG, 15, 12);
                head(&mut c, 17 - 2 * jolt, 1 + jolt, false);
            }
            Action::Dig => {
                let reach = age % 2;
                c.draw(TAILS[fast_tail], 1, 1);
                c.draw(FAR_LEG, 8, 12);
                c.slanted(BODY, 5, 4, 5);
                c.draw(LEG, 5, 12);
                c.draw(FAR_LEG, 15 + 2 * reach, 12);
                c.draw(LEG, 17 - 2 * reach, 12);
                head(&mut c, 16, 7 + age / 2 % 2, true);
            }
            Action::Bark => {
                let loud = self.barks_now();
                let up = i32::from(loud);
                c.draw(TAILS[usize::from(!loud)], 1, 3 - up);
                c.draw(FAR_LEG, 8, 12);
                c.draw(FAR_LEG, 17, 12);
                c.draw(BODY, 5, 6);
                c.draw(LEG, 6, 12);
                c.draw(LEG, 15, 12);
                if loud {
                    c.draw(BARKING, 16, 0);
                } else {
                    head(&mut c, 16, 1, true);
                }
            }
        }
        c
    }

    fn surroundings(&self, canvas: &mut Canvas, top: i32) {
        let (life, floor) = (&self.life, canvas.height);
        let (age, side) = (life.age as i32, if life.left { -1 } else { 1 });
        if let Some(ball) = self.ball {
            // It jumps while it is fast.
            let jump = if ball.speed.abs() > 1 { [0, 2, 3, 2][(age % 4) as usize] } else { 0 };
            canvas.draw(BALL[(ball.x / 3 % 2) as usize], ball.x - 2, floor - 5 - jump);
        }
        if self.action == Action::Dig {
            // The earth flies out behind it.
            let high = (age / 8).min(3);
            canvas.draw(&HEAP[(3 - high) as usize..], life.x - side * 19 - 4, floor - high);
            for clod in 0..4 {
                let t = (age + 2 * clod) % 8;
                let (x, y) = (life.x - side * (9 + 2 * t), floor - 4 - t * (7 - t) * 2 / 3);
                canvas.draw(&["mm", "mm"], x, y);
            }
        }
        // It stands there a little longer than the mouth is open.
        if self.action == Action::Bark && life.age % 14 < 10 {
            let says = if lang::german() { WUFF } else { WOOF };
            let long = says[0].len() as i32;
            let x = if life.left { life.x - 17 - long } else { life.x + 17 };
            canvas.draw(says, x.clamp(0, (canvas.width - long).max(0)), top + if self.barks_now() { 0 } else { 1 });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use eframe::egui;

    use super::*;
    use crate::pet::tests::{check, draw};

    #[test]
    fn pictures_are_rectangles_of_known_dots() {
        check(&[HEAD, &CLOSED.2, BARKING, BODY, LEG, FAR_LEG, TAILS[0], TAILS[1], SITTING, SITTING_TAILS[0], SITTING_TAILS[1], PAW]);
        check(&[SCRATCHING, LYING, BONE, HEAP, BALL[0], BALL[1], WUFF, WOOF]);
    }

    #[test]
    fn does_everything_and_stays_in_its_area() {
        let mut dog = Dog::new(Life::new(7));
        let mut seen = std::collections::HashSet::new();
        let mut fetched = false;
        for _ in 0..30 * 60 * SECOND {
            dog.step(87);
            seen.insert(std::mem::discriminant(&dog.action));
            fetched |= matches!(dog.action, Action::Fetch { home: Some(_) });
            assert!((MARGIN..=87 - MARGIN).contains(&dog.life.x), "{}", dog.life.x);
            assert!(dog.ball.is_none_or(|ball| (4..=82).contains(&ball.x)));
        }
        assert_eq!(seen.len(), 10, "all but giving its paw and barking, which take a user and a call");
        assert!(fetched);
    }

    #[test]
    fn barks_while_a_call_rings_even_if_nobody_looks_after_it() {
        let ctx = egui::Context::default();
        let mut dog = Dog::new(Life::new(7));
        for time in [0.0, 0.1, 0.2] {
            draw(&ctx, &mut dog, time, false, false, true);
        }
        assert_eq!(dog.action, Action::Sleep, "alone without a graphics card");
        let wait = draw(&ctx, &mut dog, 100.0, false, true, true);
        assert!(dog.barks() && wait < Duration::from_secs(1), "{:?} {wait:?}", dog.action);
        // It does not stop by itself, nor for a hand.
        for step in 1..=60 * SECOND {
            draw(&ctx, &mut dog, 100.0 + f64::from(step) / f64::from(SECOND), false, true, true);
            assert!(dog.barks());
        }
        dog.stroke();
        assert!(dog.barks() && dog.life.hearts > 0);
        draw(&ctx, &mut dog, 161.0, true, false, false);
        assert_eq!(dog.action, Action::Sit, "the call is taken");
        let wait = draw(&ctx, &mut dog, 162.0, false, false, true);
        assert!(dog.action == Action::Sleep && wait > Duration::from_secs(3600), "{:?} {wait:?}", dog.action);
    }

    #[test]
    fn what_it_barks_is_to_be_seen_wherever_it_stands() {
        for x in MARGIN..=87 - MARGIN {
            let mut dog = Dog::new(Life::new(7));
            dog.life.x = x;
            dog.hear(true, 87);
            let texts = |dog: &Dog| dog.scene(87, 18).dots.iter().filter(|dot| **dot == b'Z').count();
            let whole = if lang::german() { WUFF } else { WOOF }.iter().flat_map(|line| line.bytes()).filter(|dot| *dot == b'Z').count();
            assert_eq!(texts(&dog), whole, "at {x}");
            dog.life.age = 12;
            assert_eq!(texts(&dog), 0, "it takes a breath");
        }
    }

    #[test]
    fn gives_its_paw_when_stroked_but_sleeps_on() {
        let mut dog = Dog::new(Life::new(7));
        dog.stroke();
        assert!(dog.gives_paw());
        for _ in 0..3 * SECOND {
            dog.step(87);
        }
        assert!(!dog.gives_paw() && dog.life.hearts == 0);
        dog.begin(Action::Sleep, 100);
        dog.stroke();
        assert!(dog.sleeps() && dog.life.hearts > 0);
    }
}
