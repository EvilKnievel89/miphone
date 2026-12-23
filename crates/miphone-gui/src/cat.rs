//! A cat in pixels that lives below the dial pad, if the user lets it. It strolls about, sits,
//! washes itself, plays with a ball of wool and sleeps; a click on it makes it purr.
//!
//! Everything is drawn by the program from the small pictures below, one letter per dot.

use crate::pet::{Ball, Canvas, Figure, Gait, Life, MARGIN, POSE, Pet, SECOND, Sprite};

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
const FIGURE: Figure = Figure {
    body: &[
        "..##############.",
        ".#oodoodoodooooo#",
        "#ooodoodoodooooo#",
        "#ooodoodoodooooo#",
        "#ooooooooooooooo#",
        "#owwwwwwwwwwwwoo#",
        ".###############.",
    ],
    leg: &[".oo.", "#oo#", "#oo#", "#oo#", "#oo#", "#ww#", ".##."],
    far_leg: &["#dd#", "#dd#", "#dd#", "#dd#", "#dd#", "#dd#", ".##."],
};
const TAILS: [Sprite; 2] = [
    &[".##...", "#oo#..", "#do#..", ".#oo#.", ".#do##", "..#ooo", "..#ooo", "...#oo"],
    &["......", ".##...", "#oo#..", "#ddo#.", ".#ooo#", "..#doo", "..#ooo", "...#oo"],
];
/// Sitting, seen from the front, below the head.
const SITTING: Sprite = &[
    "..#ooooooo#..",
    "..#owwwwwo#..",
    ".#oowwwwwoo#.",
    ".#doowwwood#.",
    "#oo#ooooo#oo#",
    "#dd#oo#oo#dd#",
    "#oo#ww#ww#oo#",
    ".###########.",
];
/// The tail beside it, from lying to raised.
const SITTING_TAILS: [Sprite; 3] = [
    &["......", "......", "..####", ".#odoo", "#ooooo", ".#####"],
    &["......", ".##...", "#oo###", "#odooo", ".#oooo", "..####"],
    &[".##...", "#oo#..", "#do###", "#oodoo", ".#oooo", "..####"],
];
/// A front leg raised to wash with, as much of it as there is above the body.
const ARM: Sprite = &[".##.", "#ww#", "#oo#", "#oo#", "#oo#", "#oo#", "#oo#"];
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
/// Where the sitting cat is in its field: the head is as far in front as while it walks.
const SEAT: i32 = 14;
/// The front legs stretched out on the floor.
const REACHING: Sprite = &["#########....", "##ooooooo###.", ".#ooooooowww#", "..##########."];
/// A front paw that reaches for the ball.
const PAW: Sprite = &["ooo####.", "oooooww#", "#ooooww#", ".######."];
const WOOL: Sprite = &["..TTT..", ".TtTtT.", "TttTttT", "TTttTtT", "TtTttTT", ".TtTtT.", "..TTT.."];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Walk { to: i32 },
    Sit,
    Wash,
    Sleep,
    Stretch,
    /// Runs after the ball of wool, and hits it this many times more. After a hit the paw stays
    /// out for so many steps while the ball gets away.
    Play { hits: u32, paw: u32 },
    Purr,
}

#[derive(Debug, Clone, Copy)]
pub struct Cat {
    life: Life,
    action: Action,
}

impl Default for Cat {
    fn default() -> Cat {
        Cat::new(Life::default())
    }
}

impl Cat {
    fn new(life: Life) -> Cat {
        Cat { life, action: Action::Sit }
    }

    fn begin(&mut self, action: Action, lasts: u32) {
        let head = self.head();
        self.action = action;
        self.life.begin(lasts, head);
        // The ball it does not play with any more rolls away.
        if let Some(ball) = &mut self.life.ball {
            ball.leave(self.life.x);
        }
    }

    /// Chooses what comes next.
    fn go_on(&mut self, width: i32) {
        if self.action == Action::Sleep {
            return self.begin(Action::Stretch, 2 * SECOND);
        }
        let life = &mut self.life;
        let (action, lasts) = loop {
            let (action, lasts) = match life.random(13) {
                0..=2 => (Action::Sit, 3 * SECOND + life.random(5 * SECOND)),
                3 | 4 => (Action::Wash, 3 * SECOND + life.random(3 * SECOND)),
                // It falls asleep only where it sits.
                5 | 6 if !matches!(self.action, Action::Sit | Action::Wash | Action::Purr) => continue,
                5 | 6 => (Action::Sleep, 12 * SECOND + life.random(12 * SECOND)),
                7 | 8 if life.ball.is_some() => continue,
                7 | 8 => (Action::Play { hits: 2 + life.random(3), paw: 0 }, 30 * SECOND),
                _ => match life.somewhere(width) {
                    Some(to) => (Action::Walk { to }, 60 * SECOND),
                    None => continue,
                },
            };
            if std::mem::discriminant(&action) != std::mem::discriminant(&self.action) {
                break (action, lasts);
            }
        };
        self.begin(action, lasts);
        // It sets off to the right side at once.
        match action {
            Action::Walk { to } => self.life.face(to < self.life.x),
            Action::Play { .. } => {
                let ball = Ball::thrown(self.life.x, width);
                self.life.face(ball.x < self.life.x);
                self.life.ball = Some(ball);
            }
            _ => {}
        }
    }

    /// How its legs go.
    fn gait(&self) -> Gait {
        match self.action {
            Action::Play { paw: 0, .. } if self.life.stands() => Gait::default(),
            Action::Play { paw: 0, .. } => Gait::gallop(self.life.run(), 2),
            // The leg it reaches out with is lifted.
            Action::Play { .. } => Gait { front: (0, 3), ..Gait::default() },
            _ => Gait::walk(self.life.walked, 2),
        }
    }

    /// How high the paw is it washes itself with: it licks it, then it goes up to the ear twice.
    fn paw(&self) -> i32 {
        [7, 7, 7, 7, 5, 6, 5, 6][(self.life.age / 2 % 8) as usize]
    }

    /// Where its head is.
    fn head(&self) -> (i32, i32) {
        self.life.head(match self.action {
            // It holds it still while it walks.
            Action::Walk { .. } => (17, 1),
            Action::Play { .. } => (17, 1 + self.gait().low),
            Action::Sit | Action::Purr => (SEAT + 1, 1),
            Action::Wash => (SEAT + 1, if self.paw() < 7 { 2 } else { 1 }),
            Action::Sleep => (17, 8),
            Action::Stretch => (16, 6),
        })
    }

    #[cfg(test)]
    pub fn purrs(&self) -> bool {
        self.action == Action::Purr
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
        self.life.pass(width);
        let mut done = self.life.age >= self.life.lasts;
        match self.action {
            Action::Walk { to } => done |= self.life.approach(to, 1, width),
            Action::Play { hits, paw } => {
                if let Some(mut ball) = self.life.ball {
                    let way = ball.x - self.life.x;
                    let out = paw > 0;
                    let paw = paw.saturating_sub(1);
                    self.action = Action::Play { hits, paw };
                    if paw > 0 {
                        // It lets the ball get away.
                    } else if way.abs() > 11 {
                        self.life.approach(ball.x - way.signum() * 11, 2, width);
                    } else if self.life.left != (way < 0) {
                        // It looks where the ball is.
                        self.life.face(way < 0);
                    } else if out {
                        // It takes the paw back first.
                    } else if hits == 0 {
                        done = true;
                    } else {
                        // Towards the side with more room, so that it does not stay in a corner.
                        let away = if ball.x < width / 4 { 1 } else if ball.x > width * 3 / 4 { -1 } else if self.life.left { -1 } else { 1 };
                        ball.speed = away * (3 + self.life.random(3) as i32);
                        self.life.ball = Some(ball);
                        self.action = Action::Play { hits: hits - 1, paw: SECOND / 2 + 1 };
                    }
                }
            }
            _ => {}
        }
        self.life.x = self.life.x.clamp(MARGIN, (width - MARGIN).max(MARGIN));
        // It turns round before it does something else.
        if done && self.life.turning == 0 {
            self.go_on(width);
        }
    }

    /// It was stroked. A sleeping cat sleeps on.
    fn stroke(&mut self) {
        self.life.love();
        match self.action {
            Action::Sleep => {}
            Action::Purr => self.life.lasts = self.life.age + 3 * SECOND,
            _ => self.begin(Action::Purr, 3 * SECOND),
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
        matches!(self.action, Action::Walk { .. } | Action::Play { .. }) || self.life.ball.is_some()
    }

    fn pose(&self) -> Canvas {
        let mut c = Canvas::new(POSE.0, POSE.1);
        if self.life.turning > 0 {
            c.draw(SITTING, 8, 9);
            c.draw(HEAD, 9, 1);
            return c;
        }
        let age = self.life.age as i32;
        // A short blink every few seconds.
        let mut awake = age % 26 < 24;
        let tail = TAILS[(age / 4 % 2) as usize];
        match self.action {
            Action::Walk { .. } | Action::Play { .. } => {
                let gait = self.gait();
                c.on_legs(&FIGURE, 5, 6 + gait.low, i32::MAX, gait);
                c.draw(tail, 1, 2 + gait.low);
                if let Action::Play { paw: 1.., .. } = self.action {
                    c.draw(PAW, 16, 11);
                }
            }
            Action::Sit | Action::Wash | Action::Purr => {
                awake &= self.action == Action::Sit;
                // The tip of the tail goes up now and then.
                let tail = [0, 0, 0, 0, 0, 0, 0, 1, 2, 2, 2, 1][(age / 2 % 12) as usize];
                c.draw(SITTING_TAILS[tail], SEAT - 5, 11);
                c.draw(SITTING, SEAT, 9);
            }
            Action::Sleep => {
                awake = false;
                c.draw(CURLED, 2, 8);
                if age / 8 % 2 == 1 {
                    c.draw(&CURLED[..5], 2, 7);
                }
            }
            Action::Stretch => {
                awake = false;
                c.leg(FIGURE.far_leg, 7, 10, (0, 0));
                c.slanted(FIGURE.body, 4, 5, 4);
                c.leg(FIGURE.leg, 5, 11, (0, 0));
                c.draw(tail, 0, 1);
                c.draw(REACHING, 16, 13);
            }
        }
        let (x, y) = self.head();
        c.draw(HEAD, x, y);
        if !awake {
            c.draw(&CLOSED.1, x, y + CLOSED.0);
        }
        if self.action == Action::Wash {
            c.draw(&ARM[..(11 - self.paw()) as usize], SEAT + 8, self.paw());
            // It licks it as soon as its head is up.
            if self.paw() == 7 && age / 2 % 2 == 0 && y == 1 {
                c.draw(&["pp"], SEAT + 7, 8);
            }
        }
        c
    }

    fn surroundings(&self, canvas: &mut Canvas, _top: i32) {
        if let Some(ball) = self.life.ball {
            canvas.rolled(WOOL, ball.x - 3, canvas.height - 7 - ball.height, (2 * ball.x).div_euclid(11));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use eframe::egui;

    use super::*;
    use crate::pet::tests::{check, check_waits, click, draw, live, rows_drawn, stands_firmly};

    #[test]
    fn pictures_are_rectangles_of_known_dots() {
        check(&[HEAD, &CLOSED.1, FIGURE.body, FIGURE.leg, FIGURE.far_leg, SITTING, ARM, CURLED, REACHING, PAW, WOOL]);
        check(&TAILS);
        check(&SITTING_TAILS);
    }

    #[test]
    fn does_everything_and_stays_whole_and_in_its_area() {
        let mut seen = std::collections::HashSet::new();
        let mut pictures = 0;
        live(Cat::new(Life::new(7)), 87, |cat| {
            pictures += 1;
            if pictures % 500 == 0 {
                cat.stroke();
            }
            seen.insert(std::mem::discriminant(&cat.action));
            assert!(cat.pose().dots.iter().filter(|dot| **dot == b'p').count() > 2, "nothing hides its nose or an ear: {:?}", cat.action);
            assert!(cat.life.ball.is_none_or(|ball| (-4..=90).contains(&ball.x)));
            if matches!(cat.action, Action::Play { paw: 0, .. }) && cat.life.stands() && cat.life.turning == 0 {
                assert!(stands_firmly(&cat.pose()), "its legs rest while it waits: {:?}", cat.life);
            }
            if let Action::Walk { to } = cat.action {
                assert!(cat.life.left == (to < cat.life.x) || to == cat.life.x, "it looks where it goes from the first picture on");
                assert!(cat.life.age > 0 || (to - cat.life.x).abs() > 9, "it does not get up for nothing");
            }
        });
        assert_eq!(seen.len(), 7);
    }

    #[test]
    fn hits_the_wool_only_when_it_has_got_away() {
        let mut cat = Cat::new(Life::new(7));
        let (mut left, mut last, mut hit) = (0, 0, 0);
        for step in 0..60 * 60 * SECOND {
            let before = cat.action;
            cat.step(87);
            let Action::Play { hits, .. } = cat.action else { continue };
            if hits + 1 == left {
                assert!(step - last > 4, "{} steps after the hit before", step - last);
                assert!(matches!(before, Action::Play { paw: 0, .. }), "it takes the paw back first");
                let ball = cat.life.ball.unwrap().x;
                assert!((ball - cat.life.x).abs() <= 11 && cat.life.left == (ball < cat.life.x), "it looks where it hits: {:?}", cat.life);
                (last, hit) = (step, hit + 1);
            }
            left = hits;
        }
        assert!(hit > 50, "{hit}");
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
        let (action, wait) = draw(500.2, false, false);
        assert!(action == Action::Sleep && wait < Duration::from_secs(1), "time did not pass for it: {action:?} {wait:?}");
        let (action, wait) = draw(500.4, false, false);
        assert!(action == Action::Stretch && wait < Duration::from_secs(1), "{action:?} {wait:?}");
        assert!(cat.life.age < 2, "it is not in the middle of it: {:?}", cat.life);
    }

    #[test]
    fn feels_a_hand_after_a_rest_as_well() {
        let ctx = egui::Context::default();
        let mut cat = Cat::new(Life::new(7));
        for time in [0.0, 0.1, 0.2] {
            draw(&ctx, &mut cat, time, true, false, true);
        }
        draw(&ctx, &mut cat, 100.0, true, false, true);
        assert_eq!(cat.action, Action::Sleep, "the mouse rests");
        click(&ctx, &mut cat, 100.1);
        draw(&ctx, &mut cat, 100.2, true, false, true);
        assert!(cat.life.hearts > 0, "{:?}", cat.life);
    }

    #[test]
    fn asks_for_a_picture_when_something_changes() {
        check_waits(Cat::new(Life::new(7)));
        let mut cat = Cat::new(Life::new(7));
        assert!(cat.unchanged(87, 22) > 1, "nothing moves at first");
        cat.begin(Action::Walk { to: 60 }, 100);
        assert_eq!(cat.unchanged(87, 22), 1);
    }

    #[test]
    fn is_never_cut_off() {
        for scale in [1.0, 1.1, 1.375, 1.65, 1.925, 2.2, 2.75, 3.3] {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(scale);
            rows_drawn(&ctx, &mut Cat::new(Life::new(7)), 0.0); // the scale counts from the next picture on
            for height in 0..90 {
                let rows = rows_drawn(&ctx, &mut Cat::new(Life::new(7)), height as f32 + 0.3);
                // The upper row of the sitting cat's field is empty.
                assert!(rows == 16 || rows == 0 && height < 34, "{rows} rows in {height} points at {scale}");
            }
        }
    }

    #[test]
    fn stays_where_it_is_when_its_dots_become_smaller() {
        let ctx = egui::Context::default();
        let mut cat = Cat::new(Life::new(7));
        (cat.life.x, cat.life.ball) = (60, Some(Ball::lying(72)));
        for (height, x, ball) in [(62.0, 60, 72), (40.0, 90, 108), (62.0, 60, 72)] {
            rows_drawn(&ctx, &mut cat, height);
            assert_eq!((cat.life.x, cat.life.ball.map(|ball| ball.x)), (x, Some(ball)), "in {height} points");
        }
    }

    #[test]
    fn runs_dot_by_dot_with_a_graphics_card() {
        for (software, wait) in [(false, 62), (true, 250)] {
            let ctx = egui::Context::default();
            let mut cat = Cat::new(Life::new(7));
            for time in [0.0, 0.1, 0.2] {
                draw(&ctx, &mut cat, time, true, false, software);
            }
            // It has a long way to the ball.
            (cat.life.x, cat.life.ball) = (MARGIN, Some(Ball::lying(80)));
            cat.begin(Action::Play { hits: 1, paw: 0 }, 100);
            cat.life.ball = Some(Ball::lying(80));
            draw(&ctx, &mut cat, 0.5, true, false, software);
            let found = draw(&ctx, &mut cat, 0.75, true, false, software);
            assert!(found.as_millis().abs_diff(wait) < 2, "{found:?} with software {software}: {:?}", cat.life);
        }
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
        // When it is stroked again the hearts rise on, and it only purrs for longer.
        cat.stroke();
        (0..10).for_each(|_| cat.step(87));
        let (age, hearts) = (cat.life.age, cat.life.hearts);
        cat.stroke();
        assert!((cat.life.age, cat.life.hearts) == (age, hearts) && cat.life.lasts > 3 * SECOND, "{:?}", cat.life);
        cat.begin(Action::Sleep, 100);
        cat.stroke();
        assert!(cat.action == Action::Sleep && cat.life.hearts > 0);
    }
}
