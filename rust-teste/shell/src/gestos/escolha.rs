//! Escolher o app no Exposé: um toque de três dedos, ou outro deslize para baixo.
//! Só vale um contato novo. O gesto que abriu o Exposé e o que trocou de app não
//! escolhem nada, mesmo que os dedos fiquem no touchpad.
use std::collections::HashMap;

use super::SwipeDetector;

const TAP_MAX_MS: f64 = 300.0;
/// Quanto cada dedo pode andar num toque (o touchpad vai de 0 a 1).
const TAP_MAX_MOVE: f32 = 0.03;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Choice {
    Pass,
    /// Já escolheu. Os outros detectores esperam os dedos saírem, senão o
    /// resto do mesmo deslize abriria o Exposé de novo.
    Hold,
    Pick,
}

#[derive(Default)]
pub(super) struct ExposeChoice {
    touching: bool,
    valid: bool,
    picked: bool,
    moved: bool,
    began_ms: f64,
    max: usize,
    starts: HashMap<u32, (f32, f32)>,
    down: SwipeDetector,
}

impl ExposeChoice {
    /// `active`: o Exposé do app está aberto com a troca por gestos ligada.
    /// `target`: quantos dedos abrem o Exposé (3 ou 4). Três sempre valem.
    pub(super) fn update(&mut self, contacts: &HashMap<u32, (f32, f32)>, active: bool, target: usize, now_ms: f64) -> Choice {
        let n = contacts.len();
        if n == 0 {
            let tap = self.valid && active && !self.moved && self.max == 3 && now_ms - self.began_ms <= TAP_MAX_MS;
            *self = Self::default();
            return if tap { Choice::Pick } else { Choice::Pass };
        }
        if !self.touching {
            self.touching = true;
            self.valid = active;
            self.began_ms = now_ms;
        }
        if self.picked {
            return Choice::Hold;
        }
        self.valid &= active;
        if !self.valid {
            return Choice::Pass;
        }
        if n > self.max {
            // Outro dedo muda o centro de lugar: meça o deslize de novo.
            self.max = n;
            self.down.reset();
        }
        for (id, &(x, y)) in contacts {
            let (x0, y0) = *self.starts.entry(*id).or_insert((x, y));
            self.moved |= (x - x0).abs() > TAP_MAX_MOVE || (y - y0).abs() > TAP_MAX_MOVE;
        }
        let fingers = if target == 4 && self.max >= 4 { 4 } else { 3 };
        let sum = contacts.values().fold((0.0, 0.0), |a, p| (a.0 + p.0, a.1 + p.1));
        let center = (sum.0 / n as f32, sum.1 / n as f32);
        if self.max <= fingers && self.down.feed_down(n, fingers, center, now_ms) {
            self.picked = true;
            return Choice::Pick;
        }
        Choice::Pass
    }

    /// Este contato virou outro gesto, ou perdemos relatórios: ele não escolhe mais.
    pub(super) fn cancel(&mut self) {
        self.valid = false;
    }

    /// O clique físico chega com os dedos no touchpad, talvez antes do primeiro `update`.
    pub(super) fn block(&mut self) {
        self.touching = true;
        self.valid = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(n: u32, dx: f32, dy: f32) -> HashMap<u32, (f32, f32)> {
        (0..n).map(|i| (i, (0.3 + 0.1 * i as f32 + dx, 0.4 + dy))).collect()
    }

    #[test]
    fn staggered_three_finger_tap_picks_on_release() {
        let mut c = ExposeChoice::default();
        for (i, n) in [1, 2, 3, 3, 2, 1].into_iter().enumerate() {
            assert_eq!(c.update(&at(n, 0.0, 0.004), true, 3, 100.0 + 15.0 * i as f64), Choice::Pass);
        }
        assert_eq!(c.update(&at(0, 0.0, 0.0), true, 3, 200.0), Choice::Pick);
        assert_eq!(c.update(&at(0, 0.0, 0.0), true, 3, 208.0), Choice::Pass);
    }

    #[test]
    fn other_touches_are_not_a_tap() {
        // (dedos, deslocamento, duração)
        for (n, dx, ms) in [(2, 0.0, 80.0), (4, 0.0, 80.0), (3, 0.05, 80.0), (3, 0.0, 400.0)] {
            let mut c = ExposeChoice::default();
            assert_eq!(c.update(&at(n, 0.0, 0.0), true, 3, 100.0), Choice::Pass);
            assert_eq!(c.update(&at(n, dx, 0.0), true, 3, 110.0), Choice::Pass);
            assert_eq!(c.update(&at(0, 0.0, 0.0), true, 3, 100.0 + ms), Choice::Pass);
        }
    }

    #[test]
    fn opening_swipe_never_picks() {
        let mut c = ExposeChoice::default();
        assert_eq!(c.update(&at(3, 0.0, 0.0), false, 3, 100.0), Choice::Pass);
        assert_eq!(c.update(&at(3, 0.0, 0.0), true, 3, 110.0), Choice::Pass);
        assert_eq!(c.update(&at(3, 0.0, 0.2), true, 3, 150.0), Choice::Pass);
        assert_eq!(c.update(&at(0, 0.0, 0.0), true, 3, 160.0), Choice::Pass);
        // O toque seguinte já vale.
        c.update(&at(3, 0.0, 0.0), true, 3, 300.0);
        assert_eq!(c.update(&at(0, 0.0, 0.0), true, 3, 360.0), Choice::Pick);
    }

    #[test]
    fn second_swipe_down_picks_once_and_holds_until_release() {
        for (n, target) in [(3, 3), (3, 4), (4, 4)] {
            let mut c = ExposeChoice::default();
            assert_eq!(c.update(&at(n, 0.0, 0.0), true, target, 100.0), Choice::Pass);
            assert_eq!(c.update(&at(n, 0.0, 0.08), true, target, 150.0), Choice::Pick);
            // O Exposé fechou, mas os dedos continuam descendo.
            assert_eq!(c.update(&at(n, 0.0, 0.25), false, target, 200.0), Choice::Hold);
            c.cancel();
            assert_eq!(c.update(&at(1, 0.0, 0.3), false, target, 210.0), Choice::Hold);
            assert_eq!(c.update(&at(0, 0.0, 0.0), false, target, 220.0), Choice::Pass);
        }
    }

    #[test]
    fn up_sideways_and_extra_fingers_do_not_pick() {
        for (n, dx, dy) in [(3, 0.0, -0.2), (3, 0.2, 0.05), (4, 0.0, 0.2)] {
            let mut c = ExposeChoice::default();
            c.update(&at(n, 0.0, 0.0), true, 3, 100.0);
            assert_eq!(c.update(&at(n, dx, dy), true, 3, 150.0), Choice::Pass);
            assert_eq!(c.update(&at(0, 0.0, 0.0), true, 3, 160.0), Choice::Pass);
        }
    }

    #[test]
    fn a_landing_finger_does_not_look_like_a_swipe() {
        let mut c = ExposeChoice::default();
        let mut f = HashMap::from([(0, (0.3, 0.2)), (1, (0.4, 0.2)), (2, (0.5, 0.2))]);
        c.update(&f, true, 4, 100.0);
        f.insert(3, (0.6, 0.9));
        assert_eq!(c.update(&f, true, 4, 108.0), Choice::Pass);
        assert_eq!(c.update(&f, true, 4, 116.0), Choice::Pass);
    }

    #[test]
    fn slides_and_clicks_cancel_the_pick() {
        for click in [false, true] {
            let mut c = ExposeChoice::default();
            if click {
                c.block();
            } else {
                c.update(&at(3, 0.0, 0.0), true, 3, 100.0);
                c.cancel();
            }
            assert_eq!(c.update(&at(3, 0.0, 0.0), true, 3, 110.0), Choice::Pass);
            assert_eq!(c.update(&at(3, 0.0, 0.2), true, 3, 140.0), Choice::Pass);
            assert_eq!(c.update(&at(0, 0.0, 0.0), true, 3, 150.0), Choice::Pass);
        }
    }
}
