//! A cat in pixels that lives below the dial pad, if the user lets it. It strolls about, sits,
//! washes itself, plays with a ball of wool and sleeps; a click on it makes it purr.
//!
//! Everything is drawn by the program from the small pictures below, one letter per dot.

use crate::pet::{Ball, Canvas, Life, MARGIN, POSE, Pet, SECOND, Sprite};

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

#[derive(Debug, Clone, Copy)]
pub struct Cat {
    life: Life,
    action: Action,
    /// The ball of wool.
    ball: Option<Ball>,
}

impl Default for Cat {
    fn default() -> Cat {
        Cat::new(Life::default())
    }
}

impl Cat {
    fn new(life: Life) -> Cat {
        Cat { life, action: Action::Sit, ball: None }
    }

    fn begin(&mut self, action: Action, lasts: u32) {
        (self.action, self.life.age, self.life.lasts) = (action, 0, lasts);
        self.ball = None;
    }

    /// Chooses what comes next.
    fn go_on(&mut self, width: i32) {
        if self.action == Action::Sleep {
            return self.begin(Action::Stretch, 2 * SECOND);
        }
        let life = &mut self.life;
        let (action, lasts) = loop {
            let (action, lasts) = match life.random(12) {
                0..=2 => (Action::Sit, 3 * SECOND + life.random(5 * SECOND)),
                3 | 4 => (Action::Wash, 3 * SECOND + life.random(3 * SECOND)),
                5 => (Action::Sleep, 12 * SECOND + life.random(12 * SECOND)),
                6 | 7 => (Action::Play { hits: 2 + life.random(3) }, 20 * SECOND),
                _ => (Action::Walk { to: life.somewhere(width) }, 60 * SECOND),
            };
            if std::mem::discriminant(&action) != std::mem::discriminant(&self.action) {
                break (action, lasts);
            }
        };
        self.begin(action, lasts);
        if let Action::Play { .. } = action {
            self.ball = Some(Ball::thrown(self.life.x, width));
        }
    }

    #[cfg(test)]
    pub fn purrs(&self) -> bool {
        self.action == Action::Purr
    }
}

fn head(c: &mut Canvas, x: i32, y: i32, awake: bool) {
    c.draw(HEAD, x, y);
    if !awake {
        c.draw(&CLOSED.1, x, y + CLOSED.0);
    }
}

impl Pet for Cat {
    fn life(&self) -> &Life {
        &self.life
    }

    fn life_mut(&mut self) -> &mut Life {
        &mut self.life
    }

    fn step(&mut self, width: i32) {
        self.life.age += 1;
        self.life.hearts = self.life.hearts.saturating_sub(1);
        let mut done = self.life.age >= self.life.lasts;
        match self.action {
            Action::Walk { to } => done |= self.life.approach(to, 1, width),
            Action::Play { hits } => {
                if let Some(mut ball) = self.ball {
                    ball.roll(width, self.life.age);
                    let way = ball.x - self.life.x;
                    if way.abs() > 11 {
                        self.life.approach(ball.x - way.signum() * 11, 2, width);
                    } else if hits == 0 {
                        done = true;
                    } else {
                        // Towards the side with more room, so that it does not stay in a corner.
                        let away = if ball.x < width / 4 { 1 } else if ball.x > width * 3 / 4 { -1 } else if self.life.left { -1 } else { 1 };
                        ball.speed = away * (3 + self.life.random(3) as i32);
                        self.action = Action::Play { hits: hits - 1 };
                    }
                    self.ball = Some(ball);
                }
            }
            _ => {}
        }
        self.life.x = self.life.x.clamp(MARGIN, (width - MARGIN).max(MARGIN));
        if done {
            self.go_on(width);
        }
    }

    /// It was stroked. A sleeping cat sleeps on.
    fn stroke(&mut self) {
        self.life.hearts = 3 * SECOND;
        if self.action != Action::Sleep {
            self.begin(Action::Purr, 3 * SECOND);
        }
    }

    fn doze(&mut self) {
        if self.action != Action::Sleep {
            self.begin(Action::Sleep, 0);
        }
    }

    fn sleeps(&self) -> bool {
        self.action == Action::Sleep
    }

    fn moves(&self) -> bool {
        matches!(self.action, Action::Walk { .. } | Action::Play { .. })
    }

    fn pose(&self) -> Canvas {
        let mut c = Canvas::new(POSE.0, POSE.1);
        let age = self.life.age as i32;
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
                head(&mut c, 17, 1 + bob, awake);
            }
            Action::Sit | Action::Wash | Action::Purr => {
                let purring = self.action == Action::Purr;
                c.draw(SITTING_TAILS[usize::from(age % 20 > 13)], 20, 11);
                c.draw(SITTING, 8, 9);
                if self.action == Action::Wash {
                    // The paw goes over the face, and the head nods to it.
                    let down = age / 2 % 2;
                    head(&mut c, 9, 1 + down, false);
                    c.draw(PAW, 16, 6 + down);
                    if down == 1 {
                        c.set(15, 9, b'p');
                    }
                } else {
                    head(&mut c, 9, 1, awake && !purring);
                }
            }
            Action::Sleep => {
                c.draw(CURLED, 2, 8);
                if age / 8 % 2 == 1 {
                    c.draw(&CURLED[..5], 2, 7);
                }
                head(&mut c, 15, 8, false);
            }
            Action::Stretch => {
                c.draw(TAILS[(age / 3 % 2) as usize], 0, 1);
                c.draw(FAR_LEG, 6, 12);
                c.slanted(BODY, 4, 5, 4);
                c.draw(LEG, 4, 12);
                c.draw(REACHING, 18, 14);
                head(&mut c, 16, 6, false);
            }
        }
        c
    }

    fn surroundings(&self, canvas: &mut Canvas, _top: i32) {
        if let Some(ball) = self.ball {
            canvas.draw(WOOL[(ball.x / 3 % 2) as usize], ball.x - 3, canvas.height - 7);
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
        check(&[HEAD, &CLOSED.1, BODY, LEG, FAR_LEG, TAILS[0], TAILS[1], SITTING, SITTING_TAILS[0], SITTING_TAILS[1], PAW, CURLED, REACHING, WOOL[0], WOOL[1]]);
    }

    #[test]
    fn does_everything_and_stays_in_its_area() {
        let mut cat = Cat::new(Life::new(7));
        let mut seen = std::collections::HashSet::new();
        for _ in 0..20 * 60 * SECOND {
            cat.step(87);
            seen.insert(std::mem::discriminant(&cat.action));
            assert!((MARGIN..=87 - MARGIN).contains(&cat.life.x), "{}", cat.life.x);
            assert!(cat.ball.is_none_or(|ball| (4..=82).contains(&ball.x)));
        }
        assert_eq!(seen.len(), 6, "all but purring, which takes a user");
    }

    #[test]
    fn without_a_graphics_card_it_draws_nothing_while_alone() {
        let ctx = egui::Context::default();
        let mut cat = Cat::new(Life::new(7));
        let mut draw = |time: f64, focused: bool, software: bool| {
            let wait = draw(&ctx, &mut cat, time, focused, false, software);
            (cat.action, wait)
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
        let mut cat = Cat::new(Life::new(7));
        cat.begin(Action::Sit, 100);
        let before = cat.pose().dots;
        let steps = cat.unchanged(87, 22);
        assert!(steps > 1, "nothing moves at first");
        for _ in 1..steps {
            cat.step(87);
            assert!(cat.pose().dots == before);
        }
        cat.step(87);
        assert!(cat.pose().dots != before);
        cat.begin(Action::Walk { to: 60 }, 100);
        assert_eq!(cat.unchanged(87, 22), 1);
    }

    #[test]
    fn purrs_when_stroked_but_sleeps_on() {
        let mut cat = Cat::new(Life::new(7));
        cat.stroke();
        assert_eq!(cat.action, Action::Purr);
        for _ in 0..3 * SECOND {
            cat.step(87);
        }
        assert!(cat.action != Action::Purr && cat.life.hearts == 0);
        cat.begin(Action::Sleep, 100);
        cat.stroke();
        assert!(cat.action == Action::Sleep && cat.life.hearts > 0);
    }
}
