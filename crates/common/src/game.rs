//! Game rules shared by the seed tool and the game servers: the XP curve and skill levels.

use std::time::Duration;

/// How long somebody has to answer a friend request or a guild invitation.
pub const ANSWER_WITHIN: Duration = Duration::from_secs(60);

/// How long the same request can't be made again after it was denied.
pub const DENIED_FOR: Duration = Duration::from_secs(5 * 60);

/// Highest skill level.
pub const MAX_LEVEL: i16 = 99;

/// XP needed to reach a level (WOAH's own curve: 60 × (level − 1)²).
///
/// **Inputs:** `level` – 1..=99 (values outside are clamped).
/// **Output:** total XP at which that level starts; level 1 starts at 0 and level 99 at 576,240.
pub fn xp_for_level(level: i16) -> i64 {
    let l = i64::from(level.clamp(1, MAX_LEVEL)) - 1;
    60 * l * l
}

/// Skill level for an amount of XP; the inverse of [`xp_for_level`].
///
/// **Inputs:** `xp` – total XP in the skill (negative counts as 0).
/// **Output:** the level, 1..=99.
pub fn level_for_xp(xp: i64) -> i16 {
    let xp = xp.max(0);
    // Start from the floating-point estimate, then correct for rounding.
    let mut level = (((xp as f64) / 60.0).sqrt() as i64 + 1).clamp(1, i64::from(MAX_LEVEL)) as i16;
    while level < MAX_LEVEL && xp_for_level(level + 1) <= xp {
        level += 1;
    }
    while level > 1 && xp_for_level(level) > xp {
        level -= 1;
    }
    level
}

/// Gold granted for a training session (play action *train*, SPEC Assumption 1).
///
/// **Inputs:** `xp_gained` – XP the session added (≥ 0).
/// **Output:** gold to add: 1 gold per 10 XP, rounded down.
pub fn gold_for_training(xp_gained: i64) -> i64 {
    xp_gained.max(0) / 10
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Level 1 starts at 0 XP, level 99 at 576,240, and levels above 99 are clamped.
    #[test]
    fn curve_endpoints() {
        assert_eq!(xp_for_level(1), 0);
        assert_eq!(xp_for_level(2), 60);
        assert_eq!(xp_for_level(99), 576_240);
        assert_eq!(xp_for_level(150), xp_for_level(99));
    }

    /// `level_for_xp` inverts `xp_for_level` at every level boundary.
    #[test]
    fn level_is_inverse_of_xp() {
        for level in 1..=MAX_LEVEL {
            let start = xp_for_level(level);
            assert_eq!(level_for_xp(start), level, "start of {level}");
            if level > 1 {
                assert_eq!(level_for_xp(start - 1), level - 1, "just below {level}");
            }
        }
        assert_eq!(level_for_xp(-5), 1);
        assert_eq!(level_for_xp(i64::MAX / 2), MAX_LEVEL);
    }

    /// Training pays 1 gold per 10 XP and never a negative amount.
    #[test]
    fn training_gold() {
        assert_eq!(gold_for_training(0), 0);
        assert_eq!(gold_for_training(99), 9);
        assert_eq!(gold_for_training(-10), 0);
    }
}
