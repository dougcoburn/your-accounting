//! Review-state classification for the worklist (U34).
//!
//! These functions take plain values and return plain values. They do not
//! open SQLite. The import context loads the rows; the application decides
//! which observations are in a suggestion and which draft flags apply.

/// ADR 0006 review state of one live observation. A void is not a state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewState {
    Unreviewed,
    Interpreted,
    Reconciled,
}

/// One sub-state of Interpreted. Precedence is Blocked, then Needs answer,
/// then Draft, then Ready. Exactly one is shown, and the four sum to Interpreted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterpretedSubState {
    Blocked,
    NeedsAnswer,
    Draft,
    Ready,
}

impl InterpretedSubState {
    pub fn code(self) -> &'static str {
        match self {
            Self::Blocked => "blocked",
            Self::NeedsAnswer => "needs_answer",
            Self::Draft => "draft",
            Self::Ready => "ready",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Blocked => "Blocked",
            Self::NeedsAnswer => "Needs answer",
            Self::Draft => "Draft",
            Self::Ready => "Ready",
        }
    }

    fn rank(self) -> u8 {
        match self {
            Self::Ready => 0,
            Self::Draft => 1,
            Self::NeedsAnswer => 2,
            Self::Blocked => 3,
        }
    }
}

/// The stricter of two sub-states. An observation in two draft groups shows one.
pub fn stricter(left: InterpretedSubState, right: InterpretedSubState) -> InterpretedSubState {
    if left.rank() >= right.rank() {
        left
    } else {
        right
    }
}

/// Where one non-hint observation sits on the strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripPlace {
    Unassigned,
    Suggested,
    Interpreted(InterpretedSubState),
    Reconciled,
    Voided,
}

impl StripPlace {
    pub fn lane(self) -> &'static str {
        match self {
            Self::Unassigned => "unassigned",
            Self::Suggested => "suggested",
            Self::Interpreted(_) => "interpreted",
            Self::Reconciled => "reconciled",
            Self::Voided => "voided",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Unassigned => "Unassigned",
            Self::Suggested => "Suggested",
            Self::Interpreted(sub) => sub.label(),
            Self::Reconciled => "Reconciled",
            Self::Voided => "Voided",
        }
    }

    pub fn substate(self) -> Option<InterpretedSubState> {
        match self {
            Self::Interpreted(sub) => Some(sub),
            _ => None,
        }
    }
}

/// Facts the caller measured for one current draft group. No database row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupFacts {
    /// Missing counterpart slots, including a stored expected member.
    pub expected_slots: u32,
    /// A required slot that is not an expected movement is empty (a category).
    pub slot_unfilled: bool,
    /// Member amounts do not net, on a recipe where that is the residual.
    pub residual_nonzero: bool,
    /// A typed question on this group is unanswered. No question store yet:
    /// the caller passes false until one exists.
    pub unanswered_question: bool,
}

/// One observation the strip may count. A hint row is excluded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservationFacts {
    pub hint: bool,
    pub voided: bool,
    pub review_state: ReviewState,
    /// True when this unreviewed observation is in one computed suggestion.
    pub in_suggestion: bool,
    /// Current draft groups this observation belongs to.
    pub drafts: Vec<GroupFacts>,
}

/// Sub-state of one draft group. Blocked wins, then Needs answer, then Draft.
pub fn substate(group: &GroupFacts) -> InterpretedSubState {
    if group.expected_slots > 0 {
        InterpretedSubState::Blocked
    } else if group.unanswered_question {
        InterpretedSubState::NeedsAnswer
    } else if group.slot_unfilled || group.residual_nonzero {
        InterpretedSubState::Draft
    } else {
        InterpretedSubState::Ready
    }
}

/// Strip lane for one observation. `None` is a hint row, which is not counted.
pub fn place(row: &ObservationFacts) -> Option<StripPlace> {
    if row.hint {
        return None;
    }
    if row.voided {
        return Some(StripPlace::Voided);
    }
    Some(match row.review_state {
        ReviewState::Reconciled => StripPlace::Reconciled,
        ReviewState::Interpreted => {
            let sub = row
                .drafts
                .iter()
                .map(substate)
                .reduce(stricter)
                .unwrap_or(InterpretedSubState::Draft);
            StripPlace::Interpreted(sub)
        }
        ReviewState::Unreviewed => {
            if row.in_suggestion {
                StripPlace::Suggested
            } else {
                StripPlace::Unassigned
            }
        }
    })
}

/// Observation counts. The lanes sum to the non-hint population, and the
/// four sub-states sum to Interpreted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StripCounts {
    pub unassigned: i64,
    pub suggested: i64,
    pub interpreted: i64,
    pub draft: i64,
    pub needs_answer: i64,
    pub blocked: i64,
    pub ready: i64,
    pub reconciled: i64,
    pub voided: i64,
}

impl StripCounts {
    pub fn observation_total(self) -> i64 {
        self.unassigned + self.suggested + self.interpreted + self.reconciled + self.voided
    }

    /// `rows` is the number of non-hint observations just classified.
    pub fn holds(self, rows: usize) -> bool {
        let subs = self.draft + self.needs_answer + self.blocked + self.ready;
        subs == self.interpreted && self.observation_total() == i64::try_from(rows).unwrap_or(-1)
    }
}

pub fn tally(places: &[StripPlace]) -> StripCounts {
    let mut counts = StripCounts::default();
    for place in places {
        match place {
            StripPlace::Unassigned => counts.unassigned += 1,
            StripPlace::Suggested => counts.suggested += 1,
            StripPlace::Reconciled => counts.reconciled += 1,
            StripPlace::Voided => counts.voided += 1,
            StripPlace::Interpreted(sub) => {
                counts.interpreted += 1;
                match sub {
                    InterpretedSubState::Draft => counts.draft += 1,
                    InterpretedSubState::NeedsAnswer => counts.needs_answer += 1,
                    InterpretedSubState::Blocked => counts.blocked += 1,
                    InterpretedSubState::Ready => counts.ready += 1,
                }
            }
        }
    }
    counts
}

/// A draft group the caller has already limited to the month window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowedGroup {
    pub facts: GroupFacts,
    pub in_window: bool,
}

/// Settlement-group counts. They are a second line: they do not have to
/// equal the observation lanes. `open_partial_groups` is the Blocked groups.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GroupStrip {
    pub suggested: i64,
    pub interpreted: i64,
    pub draft: i64,
    pub needs_answer: i64,
    pub blocked: i64,
    pub ready: i64,
    pub reconciled: i64,
    pub open_partial_groups: i64,
    pub expected_slots: i64,
}

impl GroupStrip {
    pub fn holds(self) -> bool {
        let subs = self.draft + self.needs_answer + self.blocked + self.ready;
        if subs != self.interpreted || self.open_partial_groups != self.blocked {
            return false;
        }
        if self.blocked == 0 {
            self.expected_slots == 0
        } else {
            self.expected_slots >= self.blocked
        }
    }
}

pub fn group_strip(
    suggested_in_window: i64,
    drafts: &[WindowedGroup],
    reconciled_in_window: i64,
) -> GroupStrip {
    let mut counts = GroupStrip {
        suggested: suggested_in_window,
        reconciled: reconciled_in_window,
        ..GroupStrip::default()
    };
    for group in drafts.iter().filter(|group| group.in_window) {
        counts.interpreted += 1;
        match substate(&group.facts) {
            InterpretedSubState::Draft => counts.draft += 1,
            InterpretedSubState::NeedsAnswer => counts.needs_answer += 1,
            InterpretedSubState::Blocked => {
                counts.blocked += 1;
                counts.open_partial_groups += 1;
                counts.expected_slots += i64::from(group.facts.expected_slots);
            }
            InterpretedSubState::Ready => counts.ready += 1,
        }
    }
    counts
}

pub fn parse_review_state(value: &str) -> Option<ReviewState> {
    match value {
        "unreviewed" => Some(ReviewState::Unreviewed),
        "interpreted" => Some(ReviewState::Interpreted),
        "reconciled" => Some(ReviewState::Reconciled),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(expected: u32, unfilled: bool, residual: bool, question: bool) -> GroupFacts {
        GroupFacts {
            expected_slots: expected,
            slot_unfilled: unfilled,
            residual_nonzero: residual,
            unanswered_question: question,
        }
    }

    fn live(state: ReviewState, suggestion: bool, drafts: Vec<GroupFacts>) -> ObservationFacts {
        ObservationFacts {
            hint: false,
            voided: false,
            review_state: state,
            in_suggestion: suggestion,
            drafts,
        }
    }

    #[test]
    fn substate_precedence_is_blocked_then_question_then_draft() {
        assert_eq!(
            substate(&group(1, true, true, true)),
            InterpretedSubState::Blocked
        );
        assert_eq!(
            substate(&group(0, true, true, true)),
            InterpretedSubState::NeedsAnswer
        );
        assert_eq!(
            substate(&group(0, true, false, false)),
            InterpretedSubState::Draft
        );
        assert_eq!(
            substate(&group(0, false, true, false)),
            InterpretedSubState::Draft
        );
        assert_eq!(
            substate(&group(0, false, false, false)),
            InterpretedSubState::Ready
        );
    }

    #[test]
    fn two_drafts_show_the_stricter_substate() {
        let row = live(
            ReviewState::Interpreted,
            true,
            vec![group(0, false, false, false), group(2, false, false, false)],
        );
        assert_eq!(
            place(&row),
            Some(StripPlace::Interpreted(InterpretedSubState::Blocked))
        );
    }

    #[test]
    fn unreviewed_splits_and_hint_and_void_leave_the_state() {
        assert_eq!(
            place(&live(ReviewState::Unreviewed, true, vec![])),
            Some(StripPlace::Suggested)
        );
        assert_eq!(
            place(&live(ReviewState::Unreviewed, false, vec![])),
            Some(StripPlace::Unassigned)
        );
        assert_eq!(
            place(&live(
                ReviewState::Reconciled,
                true,
                vec![group(1, true, true, true)]
            )),
            Some(StripPlace::Reconciled)
        );
        let mut voided = live(
            ReviewState::Interpreted,
            false,
            vec![group(1, false, false, false)],
        );
        voided.voided = true;
        assert_eq!(place(&voided), Some(StripPlace::Voided));
        let mut hint = live(ReviewState::Unreviewed, false, vec![]);
        hint.hint = true;
        assert_eq!(place(&hint), None);
    }

    #[test]
    fn an_interpreted_row_with_no_draft_facts_stays_in_the_sum() {
        assert_eq!(
            place(&live(ReviewState::Interpreted, false, vec![])),
            Some(StripPlace::Interpreted(InterpretedSubState::Draft))
        );
    }

    #[test]
    fn strip_sums_hold_after_each_lane_change() {
        let mut row = live(ReviewState::Unreviewed, false, vec![]);
        let steps = [
            StripPlace::Unassigned,
            StripPlace::Suggested,
            StripPlace::Interpreted(InterpretedSubState::Blocked),
            StripPlace::Interpreted(InterpretedSubState::NeedsAnswer),
            StripPlace::Interpreted(InterpretedSubState::Draft),
            StripPlace::Interpreted(InterpretedSubState::Ready),
            StripPlace::Reconciled,
            StripPlace::Voided,
        ];
        for expected in steps {
            match expected {
                StripPlace::Unassigned => {
                    row.review_state = ReviewState::Unreviewed;
                    row.in_suggestion = false;
                    row.voided = false;
                }
                StripPlace::Suggested => {
                    row.review_state = ReviewState::Unreviewed;
                    row.in_suggestion = true;
                    row.voided = false;
                }
                StripPlace::Interpreted(sub) => {
                    row.review_state = ReviewState::Interpreted;
                    row.voided = false;
                    row.drafts = vec![match sub {
                        InterpretedSubState::Blocked => group(1, false, false, false),
                        InterpretedSubState::NeedsAnswer => group(0, false, false, true),
                        InterpretedSubState::Draft => group(0, true, false, false),
                        InterpretedSubState::Ready => group(0, false, false, false),
                    }];
                }
                StripPlace::Reconciled => {
                    row.review_state = ReviewState::Reconciled;
                    row.voided = false;
                }
                StripPlace::Voided => row.voided = true,
            }
            let got = place(&row);
            assert_eq!(got, Some(expected));
            let counts = tally(&[got.expect("lane")]);
            assert!(counts.holds(1), "{counts:?}");
        }
    }

    #[test]
    fn hint_rows_are_outside_the_population() {
        let mut hint = live(ReviewState::Unreviewed, true, vec![]);
        hint.hint = true;
        let rows = [
            hint,
            live(ReviewState::Unreviewed, false, vec![]),
            live(ReviewState::Unreviewed, true, vec![]),
        ];
        let places: Vec<_> = rows.iter().filter_map(place).collect();
        let counts = tally(&places);
        assert!(counts.holds(places.len()));
        assert_eq!(counts.observation_total(), 2);
        assert_eq!(counts.unassigned, 1);
        assert_eq!(counts.suggested, 1);
    }

    #[test]
    fn a_broken_strip_does_not_hold() {
        let counts = StripCounts {
            interpreted: 2,
            ready: 1,
            ..StripCounts::default()
        };
        assert!(!counts.holds(2));
    }

    #[test]
    fn open_partial_groups_are_the_blocked_groups() {
        let drafts = vec![
            WindowedGroup {
                facts: group(1, false, false, false),
                in_window: true,
            },
            WindowedGroup {
                facts: group(3, true, false, true),
                in_window: true,
            },
            WindowedGroup {
                facts: group(0, false, false, false),
                in_window: true,
            },
            WindowedGroup {
                facts: group(1, false, false, false),
                in_window: false,
            },
        ];
        let groups = group_strip(4, &drafts, 2);
        assert!(groups.holds(), "{groups:?}");
        assert_eq!(groups.suggested, 4);
        assert_eq!(groups.reconciled, 2);
        assert_eq!(groups.interpreted, 3);
        assert_eq!(groups.blocked, 2);
        assert_eq!(groups.ready, 1);
        assert_eq!(groups.open_partial_groups, 2);
        assert_eq!(groups.expected_slots, 4);
    }
}
