//! A dog in pixels that lives below the dial pad, if the user lets it. It fetches the ball, digs
//! for bones, sniffs about, scratches itself and chases its tail; a click on it makes it give
//! its paw. While a call rings it barks, to be seen only.

use miphone::lang;

use crate::pet::{Ball, Canvas, Figure, Gait, Life, MARGIN, POSE, Pet, SECOND, Sprite};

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
    "#hhhbbwrrr...",
    "#hhh#wwwpp##.",
    ".###.#wwwww#.",
    "......#####..",
];
/// Seen from the front, while it turns round.
const FRONT: Sprite = &[
    "...#######...",
    "..#bbbwbbb#..",
    ".#hbbbwbbbh#.",
    "#hhbebwbebhh#",
    "#hhbbwwwbbhh#",
    "#hh#wnnnw#hh#",
    "#hh#wwnww#hh#",
    ".##.#www#.##.",
    "...##www##...",
    "...#bwwwb#...",
    "...#bwwwb#...",
    "...#bwwwb#...",
    "...#bb#bb#...",
    "...#bb#bb#...",
    "...#ww#ww#...",
    "....##.##....",
];
const FIGURE: Figure = Figure {
    body: &[
        "..##############.",
        ".#bsssssssssbbbb#",
        "#bbsssssssssbbbb#",
        "#bbbssssssssbbww#",
        "#bbbbbbbbbbbbwww#",
        "#bbbb###wwwwwww#.",
        ".####...#######..",
    ],
    leg: &[".bb.", "#bb#", "#bb#", "#bb#", "#bb#", "#ww#", "#ww#", ".##."],
    far_leg: &["#hh#", "#hh#", "#hh#", "#hh#", "#hh#", "#hh#", "#bb#", ".##."],
};
/// The tail from raised to lowered.
const TAILS: [Sprite; 3] = [
    &[".##...", "#ww#..", "#wb#..", ".#bb##", ".#bbbb", "..#bbb", "...#bb"],
    &["......", ".##...", "#ww#..", "#wbb##", ".#bbbb", "..#bbb", "...#bb"],
    &["......", "......", ".##...", "#ww###", ".#bbbb", "..##bb", "....#b"],
];
/// Sitting, from the side, below the head.
const SITTING: Sprite = &[
    "........#sbbbbww#.",
    "......##ssbbbbww#.",
    ".....#ssssbbbwww#.",
    "....#sssssbbbwww#.",
    "...#ssssssbbbww#..",
    "..#bbbbbbb#bbb#...",
    ".#bbbbbbbb#bbb#...",
    ".#bbbbbww##www#...",
    "..#############...",
];
/// The tail behind it, from lying to raised.
const SITTING_TAILS: [Sprite; 3] = [
    &["......", "......", ".###..", "#wbb##", "#wbbbb", ".#####"],
    &["......", ".##...", "#ww#..", "#wbb##", ".#bbbb", "..####"],
    &[".##...", "#ww#..", "#wbb#.", ".#bbb#", "..#bbb", "...###"],
];
/// A front paw held out.
const PAW: Sprite = &["bbb###.", "bbbbww#", "bbbbww#", "######."];
/// A hind leg that reaches the ear, and the same a little lower.
const SCRATCHING: [Sprite; 2] = [
    &["..###..", ".#www#.", ".#bb#..", "#bbb#..", "#sbb#..", "#sb#...", "#ssb##.", "#sssb#."],
    &[".......", ".......", "...###.", "..#www#", ".#bbb#.", ".#sbb#.", "#ssb##.", "#sssb#."],
];
/// Lying on the belly.
const LYING: Sprite = &[
    "...###########.....",
    "..#bsssssssssb##...",
    ".#bbsssssssssbbb#..",
    "#bbbssssssssbbbbb#.",
    "#bbbbbbbbbbbbbbbbb#",
    "#bbwwwwbbbbbbbwwww#",
    ".##################",
];
/// The tail behind it while it sleeps.
const LYING_TAIL: Sprite = &[".##..", "#wbbb", ".####"];
/// The front legs stretched out, to hold the bone.
const HOLDING: Sprite = &["##########.", "bbbbbbbwww#", "###########"];
const BONE: Sprite = &[".##...##.", "#ww###ww#", "#wwwwwww#", "#ww###ww#", ".##...##."];
/// Where the sitting dog is in its field: the head is as far in front as while it walks.
const SEAT: i32 = 9;
/// Where its head is with the nose on the floor.
const BENT: (i32, i32) = (17, 8);
/// The earth it has dug up.
const HEAP: Sprite = &["...mm...", ".mmmmmm.", "mmmmmmmm"];
const BALL: Sprite = &[".yyy.", "yyYyy", "yYyyy", "yyyyy", ".yyy."];
/// Where the ball is that it has in its mouth, from the upper left corner of its head.
const MOUTH: (i32, i32) = (8, 5);
/// How long it bends down to the ball.
const STOOP: u32 = SECOND / 2;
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
    /// Bends down to the ball: takes it, or puts it down where it was to bring it.
    Stoop { takes: bool },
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
    /// Where the earth lies that it has dug up, and how much of it: eight for each row of the
    /// heap.
    heap: (i32, u32),
}

impl Default for Dog {
    fn default() -> Dog {
        Dog::new(Life::default())
    }
}

impl Dog {
    fn new(life: Life) -> Dog {
        Dog { life, action: Action::Sit, heap: (0, 0) }
    }

    /// Goes on with this. What becomes of the ball is up to the caller.
    fn set(&mut self, action: Action, lasts: u32) {
        let head = self.head();
        self.action = action;
        self.life.begin(lasts, head);
    }

    /// Does something else from now on. The ball it has or runs after rolls away.
    fn begin(&mut self, action: Action, lasts: u32) {
        if self.has_ball() {
            self.life.ball = Some(self.ball_in_front());
        }
        self.set(action, lasts);
        if let Some(ball) = &mut self.life.ball {
            ball.leave(self.life.x);
        }
    }

    /// Whether it holds the ball in its mouth.
    fn has_ball(&self) -> bool {
        matches!(self.action, Action::Fetch { home: Some(_) } | Action::Stoop { takes: false })
    }

    /// The ball lying where it puts it down.
    fn ball_in_front(&self) -> Ball {
        Ball::lying(self.life.place(BENT.0 + MOUTH.0 + 2, 1))
    }

    /// Chooses what comes next.
    fn go_on(&mut self, width: i32) {
        match self.action {
            Action::Sleep => return self.begin(Action::Shake, 3 * SECOND / 2),
            Action::Dig => return self.begin(Action::Gnaw, 8 * SECOND),
            Action::Fetch { home: Some(_) } => return self.set(Action::Stoop { takes: false }, STOOP),
            Action::Stoop { takes: true } => {
                self.life.ball = None;
                let left = self.life.x > width / 2;
                self.set(Action::Fetch { home: Some(if left { MARGIN + 4 } else { width - MARGIN - 4 }) }, 20 * SECOND);
                return self.life.face(left);
            }
            Action::Stoop { takes: false } => {
                self.life.ball = Some(self.ball_in_front());
                return self.set(Action::Sit, 4 * SECOND);
            }
            _ => {}
        }
        let life = &mut self.life;
        let (action, lasts) = loop {
            let (action, lasts) = match life.random(14) {
                0 | 1 => (Action::Sit, 3 * SECOND + life.random(5 * SECOND)),
                2 => (Action::Scratch, 2 * SECOND + life.random(2 * SECOND)),
                // It falls asleep only where it sits or lies.
                3 | 4 if !matches!(self.action, Action::Sit | Action::Scratch | Action::Gnaw | Action::GivePaw) => continue,
                3 | 4 => (Action::Sleep, 12 * SECOND + life.random(12 * SECOND)),
                5..=7 if life.ball.is_some() => continue,
                5..=7 => (Action::Fetch { home: None }, 20 * SECOND),
                8 if self.heap.1 > 0 => continue,
                8 => (Action::Dig, 4 * SECOND + life.random(2 * SECOND)),
                9 => (Action::ChaseTail, 2 * SECOND + life.random(2 * SECOND)),
                way => match life.somewhere(width) {
                    Some(to) if way < 12 => (Action::Sniff { to }, 60 * SECOND),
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
            Action::Walk { to } | Action::Sniff { to } => self.life.face(to < self.life.x),
            Action::Fetch { .. } => {
                let ball = Ball::thrown(self.life.x, width);
                self.life.face(ball.x < self.life.x);
                self.life.ball = Some(ball);
            }
            // The earth needs room behind it.
            Action::Dig => self.life.face(self.life.x < width / 2),
            _ => {}
        }
    }

    /// How its legs go.
    fn gait(&self) -> Gait {
        let life = &self.life;
        match self.action {
            Action::Fetch { home: None } if life.stands() => Gait::default(),
            Action::Fetch { home: None } => Gait::gallop(life.run(), 3),
            Action::Fetch { .. } => Gait::walk(life.run(), 2),
            Action::ChaseTail => Gait::walk(life.beat(), 2),
            Action::Sniff { .. } => Gait::walk(life.walked, 1),
            _ => Gait::walk(life.walked, 2),
        }
    }

    /// Where its head is.
    fn head(&self) -> (i32, i32) {
        let (age, beat) = (self.life.age as i32, self.life.beat());
        self.life.head(match self.action {
            // It holds it still while it walks.
            Action::Walk { .. } | Action::Bark => (16, 1),
            Action::Fetch { .. } | Action::ChaseTail => (16, 1 + self.gait().low),
            // The nose works while it stands.
            Action::Sniff { .. } => (BENT.0, BENT.1 + if age % 32 < 22 { 0 } else { age / 2 % 2 }),
            Action::Stoop { .. } => BENT,
            Action::Sit | Action::GivePaw => (SEAT + 7, 1),
            Action::Scratch => (SEAT + 7, 2),
            Action::Sleep => (17, 9),
            // It goes the other way than the body.
            Action::Shake => (17 - beat % 2 * 2, 1 + beat % 2),
            Action::Dig => (17, 5 + age / 2 % 2),
            Action::Gnaw => (10, 5 + age / 2 % 2),
        })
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

/// Where a paw is that digs: it reaches out and scrapes the earth back.
fn dig(beat: i32) -> (i32, i32) {
    [(2, 1), (3, 0), (1, 0), (-1, 0)][(beat % 4) as usize]
}

/// Where a clod of earth is so many steps after it was thrown, up to eight: the column in the
/// field of the dog and the height above the floor. It goes one, two or four dots in each step,
/// see `flies`.
fn flight(steps: i32) -> (i32, i32) {
    (4 - 3 * steps / 2, [4, 8, 10, 11, 11, 10, 8, 6, 2][steps as usize])
}

impl Pet for Dog {
    fn life(&self) -> &Life {
        &self.life
    }

    fn life_mut(&mut self) -> &mut Life {
        &mut self.life
    }

    fn step(&mut self, width: i32) {
        self.life.pass(width);
        let age = self.life.age;
        let mut done = age >= self.life.lasts;
        self.heap = match self.action {
            Action::Dig => (self.life.place(-11, 8), age.saturating_sub(3 * self.life.pace + 1).min(8 * HEAP.len() as u32)),
            Action::Gnaw => (self.life.place(-11, 8), self.heap.1),
            // It sinks when nobody cares for it any more.
            _ => (self.heap.0, self.heap.1.saturating_sub(2)),
        };
        match self.action {
            Action::Walk { to } => done |= self.life.approach(to, 1, width),
            // Slowly, and now and then something smells so good that it stops.
            Action::Sniff { to } => done |= self.life.approach(to, i32::from(age.is_multiple_of(2) && age % 32 < 22), width),
            Action::Fetch { home: Some(home) } => done |= self.life.approach(home, 2, width),
            Action::Fetch { home: None } => {
                if let Some(mut ball) = self.life.ball {
                    let way = ball.x - self.life.x;
                    if way.abs() <= 12 {
                        self.set(Action::Stoop { takes: true }, STOOP);
                    } else {
                        self.life.approach(ball.x - way.signum() * 12, 3, width);
                    }
                    if (ball.x - self.life.x).abs() <= 12 {
                        // It stops the ball with its nose.
                        (ball.x, ball.speed) = (self.life.x + way.signum() * 12, 0);
                        self.life.ball = Some(ball);
                    }
                }
            }
            Action::ChaseTail if age % (2 * self.life.pace) == self.life.pace => self.life.face(!self.life.left),
            _ => {}
        }
        self.life.x = self.life.x.clamp(MARGIN, (width - MARGIN).max(MARGIN));
        // It turns round before it does something else.
        if done && self.life.turning == 0 {
            self.go_on(width);
        }
        let jump = [0, 2, 3, 2][(self.life.beat() % 4) as usize];
        if let Some(ball) = &mut self.life.ball {
            // It jumps while it is fast.
            ball.height = if ball.speed.abs() > 1 { jump } else { 0 };
        }
    }

    /// It was stroked. A sleeping dog sleeps on, and a barking one has other things to do.
    fn stroke(&mut self) {
        self.life.love();
        match self.action {
            Action::Sleep | Action::Bark => {}
            Action::GivePaw => self.life.lasts = self.life.age + 3 * SECOND,
            _ => self.begin(Action::GivePaw, 3 * SECOND),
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
            self.life.face(self.life.x > width / 2);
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
            || self.life.ball.is_some_and(|ball| ball.speed != 0)
            || self.heap.1 > 0 && self.action != Action::Gnaw
    }

    fn flies(&self) -> i32 {
        if self.action == Action::Dig { 4 } else { 0 }
    }

    fn pose(&self) -> Canvas {
        let mut c = Canvas::new(POSE.0, POSE.1);
        let (life, age, beat) = (&self.life, self.life.age as i32, self.life.beat());
        let (x, y) = self.head();
        if life.turning > 0 {
            c.draw(FRONT, 8, 1);
            if self.has_ball() {
                c.draw(BALL, 12, 7);
            }
            return c;
        }
        let gait = self.gait();
        // The tail wags, at ease or quickly.
        let [slow, fast] = [age / 2, beat].map(|time| [0, 1, 2, 1][(time % 4) as usize]);
        // A short blink every few seconds.
        let mut awake = age % 26 < 24;
        match self.action {
            Action::Walk { .. } | Action::Fetch { .. } | Action::ChaseTail => {
                c.on_legs(&FIGURE, 5, 6 + gait.low, i32::MAX, gait);
                c.draw(TAILS[fast], 1, 3 + gait.low);
            }
            Action::Sniff { .. } => {
                c.on_legs(&FIGURE, 5, 5, 9, gait);
                c.draw(TAILS[fast], 1, 3);
            }
            Action::Stoop { .. } => {
                c.on_legs(&FIGURE, 5, 5, 9, Gait::default());
                c.draw(TAILS[1], 1, 3);
            }
            Action::Sit | Action::GivePaw | Action::Scratch => {
                awake &= self.action == Action::Sit;
                let tail = match self.action {
                    Action::Sit => slow,
                    Action::GivePaw => fast,
                    _ => 0,
                };
                c.draw(SITTING, SEAT, 8);
                c.draw(SITTING_TAILS[tail], SEAT - 4, 11);
            }
            Action::Sleep => {
                awake = false;
                c.draw(LYING, 3, 10);
                if age / 8 % 2 == 1 {
                    c.draw(&LYING[..4], 3, 9);
                }
                c.draw(LYING_TAIL, 0, 14);
            }
            Action::Gnaw => {
                c.draw(LYING, 3, 10);
                c.draw(TAILS[slow], 0, 7);
                // Whenever the head comes up again there is less of the bone in front of its mouth.
                let gone = (10 * (age / 4 * 4) / life.lasts.max(1) as i32).clamp(0, 9) as usize;
                c.draw(&BONE.iter().map(|line| &line[gone..]).collect::<Vec<_>>(), 21, 10);
                c.draw(HOLDING, 17, 14);
            }
            Action::Shake => {
                awake = false;
                // The body goes to and fro above the paws.
                let jolt = beat % 2 * 2 - 1;
                let still = (-jolt, 0);
                c.on_legs(&FIGURE, 5 + jolt, 6, i32::MAX, Gait { hind: still, far_hind: still, front: still, far_front: still, low: 0 });
                c.draw(TAILS[(beat % 2) as usize], 1 + jolt, 3);
            }
            Action::Dig => {
                c.on_legs(&FIGURE, 5, 4, 5, Gait { far_front: dig(beat + 2), ..Gait::default() });
                c.draw(TAILS[fast], 1, 1);
            }
            Action::Bark => {
                c.on_legs(&FIGURE, 5, 6, i32::MAX, Gait::default());
                c.draw(TAILS[if self.barks_now() { 0 } else { 1 }], 1, 3);
            }
        }
        if self.barks_now() {
            c.draw(BARKING, x, y - 1);
            return c;
        }
        c.draw(HEAD, x, y);
        if !awake {
            c.draw(&CLOSED.2, x + CLOSED.0, y + CLOSED.1);
        }
        let mouth = (x + MOUTH.0, y + MOUTH.1);
        match self.action {
            _ if self.has_ball() => c.draw(BALL, mouth.0, mouth.1.min(POSE.1 - BALL.len() as i32)),
            // The tongue hangs out of it.
            Action::Fetch { .. } => c.draw(&["pp"; 3], mouth.0, mouth.1 + 1),
            Action::Sit | Action::GivePaw => c.draw(&["pp"; 3][..if age / 4 % 2 == 0 { 2 } else { 3 }], mouth.0, mouth.1 + 1),
            _ => {}
        }
        // Some of its legs are in front of its head.
        match self.action {
            Action::GivePaw => c.draw(PAW, SEAT + 13, 10 + age / 4 % 2),
            Action::Scratch => c.draw(SCRATCHING[(beat % 2) as usize], SEAT + 4, 5),
            Action::Dig => c.leg(FIGURE.leg, 15, 12, dig(beat)),
            _ => {}
        }
        c
    }

    fn surroundings(&self, canvas: &mut Canvas, top: i32) {
        let (life, age, floor) = (&self.life, self.life.age as i32, canvas.height);
        if let Some(ball) = self.life.ball {
            canvas.rolled(BALL, ball.x - 2, floor - 5 - ball.height, ball.x.div_euclid(4));
        }
        // The heap grows out of the floor.
        let rows = self.heap.1 / 8;
        canvas.draw(&HEAP[..rows as usize], self.heap.0, floor - rows as i32);
        if self.action == Action::Dig {
            // A clod of earth flies there whenever the paw has scraped back, and the last one lands
            // in time.
            let pace = life.pace as i32;
            for far in 1..=8 {
                let thrown = age - far;
                if thrown % (4 * pace) == 3 * pace && thrown < life.lasts as i32 - 8 {
                    let (before, now) = (flight(far - 1), flight(far));
                    canvas.draw(&["mm", "mm"], life.place(life.between(before.0, now.0), 2), floor - life.between(before.1, now.1));
                }
            }
        }
        // It stands there a little longer than the mouth is open.
        if self.action == Action::Bark && life.turning == 0 && life.age % 14 < 10 {
            let says = if lang::german() { WUFF } else { WOOF };
            let long = says[0].len() as i32;
            canvas.draw(says, life.place(32, long).clamp(0, (canvas.width - long).max(0)), top + if self.barks_now() { 0 } else { 1 });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use eframe::egui;

    use super::*;
    use crate::pet::tests::{check, check_waits, draw, live, parts, stands_firmly};

    #[test]
    fn pictures_are_rectangles_of_known_dots() {
        check(&[HEAD, &CLOSED.2, BARKING, FRONT, FIGURE.body, FIGURE.leg, FIGURE.far_leg, SITTING, PAW, LYING, LYING_TAIL, HOLDING, BONE, HEAP, BALL, WUFF, WOOF]);
        check(&TAILS);
        check(&SITTING_TAILS);
        check(&SCRATCHING);
    }

    #[test]
    fn does_everything_and_stays_whole_and_in_its_area() {
        let mut seen = std::collections::HashSet::new();
        let (mut pictures, mut fetched) = (0, 0);
        live(Dog::new(Life::new(7)), 87, |dog| {
            pictures += 1;
            if pictures % 500 == 0 {
                dog.stroke();
            }
            dog.hear(pictures % 700 < 30, 87);
            seen.insert(std::mem::discriminant(&dog.action));
            assert!(dog.life.ball.is_none_or(|ball| (-4..=90).contains(&ball.x)));
            if dog.action == (Action::Fetch { home: None }) && dog.life.stands() && dog.life.turning == 0 {
                assert!(stands_firmly(&dog.pose()), "its legs rest while it waits: {:?}", dog.life);
            }
            if let Action::Walk { to } | Action::Sniff { to } = dog.action {
                assert!(dog.life.left == (to < dog.life.x) || to == dog.life.x, "it looks where it goes from the first picture on");
            }
            fetched += u32::from(dog.action == Action::Stoop { takes: false } && dog.life.age == 1);
            if dog.action == (Action::Stoop { takes: true }) {
                assert_eq!((dog.life.ball.unwrap().x - dog.life.x).abs(), 12, "the ball is where it takes it");
            }
            assert!(dog.life.turning > 0 || dog.pose().dots.contains(&b's'), "its saddle is to be seen: {:?}", dog.action);
        });
        assert_eq!(seen.len(), 13);
        assert!(fetched > 10, "{fetched}");
    }

    #[test]
    fn asks_for_a_picture_when_something_changes() {
        check_waits(Dog::new(Life::new(7)));
        check_waits(Dog { heap: (10, 24), ..Dog::new(Life::new(7)) });
    }

    #[test]
    fn moves_in_every_picture_with_and_without_a_graphics_card() {
        for pace in [1, 2] {
            for action in [Action::Shake, Action::Scratch, Action::Dig, Action::ChaseTail, Action::GivePaw, Action::Fetch { home: Some(72) }] {
                let mut dog = Dog::new(Life::new(7));
                (dog.life.x, dog.life.pace) = (MARGIN, pace);
                dog.set(action, 100);
                for _ in 0..12 {
                    let before = (dog.pose().dots, dog.life.left);
                    (0..pace).for_each(|_| dog.step(87));
                    assert!((dog.pose().dots, dog.life.left) != before, "{action:?} stands still at {:?}", dog.life);
                }
            }
        }
    }

    #[test]
    fn puts_the_ball_down_where_it_has_brought_it() {
        let mut dog = Dog::new(Life::new(7));
        dog.set(Action::Fetch { home: Some(60) }, 100);
        while dog.action != Action::Sit {
            assert!(dog.has_ball() && dog.life.ball.is_none());
            dog.step(87);
        }
        let ball = dog.life.ball.unwrap();
        assert_eq!((dog.life.x, ball.x, ball.speed), (60, 72, 0), "it lies in front of it");
        // It rolls away when something else begins.
        while dog.action == Action::Sit {
            dog.step(87);
        }
        for _ in 0..10 {
            dog.step(87);
        }
        assert!(dog.life.ball.is_none());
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
    fn the_ball_does_not_hang_in_the_air_while_it_sleeps() {
        let mut dog = Dog::new(Life::new(7));
        dog.set(Action::Fetch { home: None }, 100);
        let mut ball = Ball::lying(70);
        ball.height = 3;
        dog.life.ball = Some(ball);
        draw(&egui::Context::default(), &mut dog, 0.0, false, false, true);
        assert!(dog.sleeps() && dog.life.ball.is_some_and(|ball| ball.height == 0), "{:?}", dog.life);
    }

    #[test]
    fn earth_flies_dot_by_dot() {
        let mut dog = Dog::new(Life::new(7));
        dog.set(Action::Dig, 40);
        for step in 1..=8 {
            let ((x, y), (column, height)) = (flight(step - 1), flight(step));
            // Each dot is due when a picture is.
            assert!([column - x, height - y].iter().all(|way| *way == 0 || dog.flies() % way == 0), "step {step}");
        }
        assert_eq!(flight(8).1, 2, "it lies on the floor at last");
        assert_eq!(parts(&dog), [0, 15, 30, 45]);
        // Not before it has turned round, and then one clod whenever the paw has scraped back.
        let earth = |dog: &Dog| dog.scene(87, 22).dots.iter().filter(|dot| **dot == b'm').count();
        dog.life.face(!dog.life.left);
        while dog.life.turning > 0 {
            assert_eq!(earth(&dog), 0);
            dog.step(87);
        }
        let clods = [0; 24].map(|_| {
            dog.step(87);
            dog.heap.1 = 0;
            earth(&dog).div_ceil(4)
        });
        assert_eq!(clods, [0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2]);
        // The heap begins only when the first of them, which flies after three steps, has landed.
        dog.set(Action::Dig, 40);
        let begins = (1..40).find(|_| {
            dog.step(87);
            dog.heap.1 >= 8
        });
        assert_eq!(begins, Some(3 + 8 + 1));
    }

    #[test]
    fn nothing_covers_its_face_while_it_gnaws() {
        let mut dog = Dog::new(Life::new(7));
        dog.set(Action::Dig, 40);
        dog.begin(Action::Gnaw, 8 * SECOND);
        for _ in 0..8 * SECOND {
            let (pose, (x, y)) = (dog.pose(), dog.head());
            for (row, line) in (0..).zip(HEAD) {
                for (column, dot) in (0..).zip(line.bytes()).filter(|(_, dot)| b"wn".contains(dot)) {
                    assert_eq!(pose.dots[((y + row) * pose.width + x + column) as usize], dot, "{column}, {row} at {:?}", dog.life);
                }
            }
            dog.life.age += 1;
        }
        // What is to be seen of the bone in front of its mouth: less and less, and nothing at last.
        let left = [8, 32, 8 * SECOND - 1].map(|age| {
            dog.life.age = age;
            let pose = dog.pose();
            (10..14).flat_map(|y| (23..pose.width).map(move |x| y * POSE.0 + x)).filter(|at| pose.dots[*at as usize] != b'.').count()
        });
        assert!(left[0] > left[1] && left[1] > 0 && left[2] == 0, "{left:?}");
    }

    #[test]
    fn what_it_barks_is_to_be_seen_wherever_it_stands() {
        for x in MARGIN..=87 - MARGIN {
            let mut dog = Dog::new(Life::new(7));
            dog.life.x = x;
            dog.hear(true, 87);
            let texts = |dog: &Dog| dog.scene(87, 18).dots.iter().filter(|dot| **dot == b'Z').count();
            while dog.life.turning > 0 {
                assert_eq!(texts(&dog), 0, "it turns round first");
                dog.step(87);
            }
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
        // When it is stroked again the hearts rise on, and it only gives its paw for longer.
        dog.stroke();
        (0..10).for_each(|_| dog.step(87));
        let (age, hearts) = (dog.life.age, dog.life.hearts);
        dog.stroke();
        assert!((dog.life.age, dog.life.hearts) == (age, hearts) && dog.life.lasts > 3 * SECOND, "{:?}", dog.life);
        dog.begin(Action::Sleep, 100);
        dog.stroke();
        assert!(dog.sleeps() && dog.life.hearts > 0);
    }
}
