use super::*;
use crate::set_curve::{Shape, template};
use crate::tools::wheel_position;

/// Repeatable random numbers.
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn below(&mut self, below: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 8) % below as u64) as usize
    }

    pub fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

fn fact(id: &str, bpm: impl Into<Option<f64>>, key: &str) -> Fact {
    Fact {
        id: id.into(),
        title: id.into(),
        key: key.into(),
        side: Side {
            bpm: bpm.into(),
            key: wheel_position(key),
        },
        duration: Some(300.),
        available: true,
        ..Fact::default()
    }
    .folded()
}

pub fn random_facts(random: &mut Random, count: usize) -> Vec<Fact> {
    let genres = ["House", "Techno", ""];
    (0..count)
        .map(|index| {
            let bpm = (!random.chance(8)).then(|| 118. + random.below(24) as f64 / 2.);
            let half = random.chance(15);
            let mode = if random.chance(70) { 'A' } else { 'B' };
            let key = match random.chance(8) {
                true => String::new(),
                false => format!("{}{mode}", 1 + random.below(12)),
            };
            let mut fact = fact(
                &format!("t{index:03}"),
                bpm.map(|bpm| if half { bpm / 2. } else { bpm }),
                &key,
            );
            fact.credit = (!random.chance(10)).then(|| random.below(6));
            fact.genre = genres[random.below(3)].into();
            fact.tags = ["Peak", "Vocal"]
                .into_iter()
                .filter(|_| random.chance(50))
                .map(Into::into)
                .collect();
            fact.energy = (!random.chance(10)).then(|| (1 + random.below(10) as u8, "manual"));
            fact.rating = random.chance(50).then(|| 1. + random.below(5) as f64);
            fact.duration = (!random.chance(5)).then(|| 200. + random.below(200) as f64);
            fact.added = NaiveDate::from_ymd_opt(2026, 1 + random.below(12) as u32, 1);
            fact.available = !random.chance(5);
            fact.folded()
        })
        .collect()
}

pub fn random_plan<'a>(random: &mut Random, facts: &[Fact], slots: usize) -> Plan<'a> {
    let cells = (0..slots)
        .map(|_| match random.below(12) {
            0 | 1 => Cell::EMPTY,
            2 => Cell {
                who: Who::Gone,
                credit: Some(random.below(6)),
                pinned: false,
            },
            _ => {
                let track = random.below(facts.len());
                Cell {
                    who: Who::Track(track),
                    credit: facts[track].credit,
                    pinned: random.chance(12),
                }
            }
        })
        .collect();
    plan(cells)
}

fn plan<'a>(cells: Vec<Cell>) -> Plan<'a> {
    Plan {
        cells,
        curve: None,
        overlap: 32.,
        length: None,
    }
}

/// A plan of tracks by index, with None for an empty slot.
fn slots<'a>(facts: &[Fact], tracks: &[Option<usize>]) -> Plan<'a> {
    plan(
        tracks
            .iter()
            .map(|track| match *track {
                None => Cell::EMPTY,
                Some(track) => Cell {
                    who: Who::Track(track),
                    credit: facts[track].credit,
                    pinned: false,
                },
            })
            .collect(),
    )
}

fn options(value: Value) -> Options {
    Options::parse(&value).unwrap()
}

const FREE: Rules = Rules {
    no_repeats: false,
    artist_spacing: 0,
    skip_sessions: 0,
};

/// The ids that fit a slot, in order, with how many were left out as unknown.
fn found(
    facts: &[Fact],
    plan: &Plan,
    index: usize,
    options: &Options,
    rules: Rules,
) -> (Vec<String>, Unknown) {
    let ago = vec![None; facts.len()];
    let search = Search::new(facts, options, rules, &ago, None, &[]);
    let found = search.find(&search.place(plan, index), &search.uses(plan));
    let ids = found.tracks.iter().map(|&track| facts[track].id.clone());
    (ids.collect(), found.unknown)
}

#[test]
fn keys_match_around_the_wheel() {
    let keys = ["12A", "12B", "1A", "11A", "1B", "2A"];
    let mut facts = vec![fact("seed", 124., "12A")];
    facts.extend(keys.iter().map(|key| fact(key, 124., key)));
    for (rule, expected) in [
        ("strict", vec!["12A", "12B"]),
        ("loose", vec!["12A", "12B", "11A", "1A"]),
        ("off", vec!["11A", "12A", "12B", "1A", "1B", "2A"]),
    ] {
        for (tracks, index) in [([Some(0), None], 1), ([None, Some(0)], 0)] {
            let plan = slots(&facts, &tracks);
            let options = options(json!({"key": rule}));
            let rules = Rules::default();
            assert_eq!(
                found(&facts, &plan, index, &options, rules).0,
                expected,
                "{rule}"
            );
        }
    }
}

#[test]
fn tempo_limits_are_inclusive_and_fold_only_when_asked() {
    let facts = [
        fact("seed", 124.1, "8A"),
        fact("same", 124.1, "8A"),
        fact("three", 127.1, "8A"),
        fact("over", 127.11, "8A"),
        fact("half", 62.05, "8A"),
        fact("double", 248.2, "8A"),
        fact("half off", 63.55, "8A"),
        fact("tenth", 124.2, "8A"),
    ];
    let plan = slots(&facts, &[Some(0), None]);
    for (asked, expected) in [
        (json!({"bpm": 0}), vec!["double", "half", "same"]),
        (json!({"bpm": 0, "halfDouble": false}), vec!["same"]),
        (
            json!({"bpm": 0.1, "halfDouble": false}),
            vec!["same", "tenth"],
        ),
        (
            json!({"bpm": 3}),
            vec!["double", "half", "same", "tenth", "half off", "three"],
        ),
        (
            json!({"bpm": 3, "halfDouble": false}),
            vec!["same", "tenth", "three"],
        ),
    ] {
        let options = options(asked.clone());
        let rules = Rules::default();
        assert_eq!(
            found(&facts, &plan, 1, &options, rules).0,
            expected,
            "{asked}"
        );
    }
    let any = options(json!({"bpm": "any", "halfDouble": false}));
    assert_eq!(found(&facts, &plan, 1, &any, Rules::default()).0.len(), 7);
}

#[test]
fn unknown_values_fail_only_where_there_is_something_to_compare() {
    let facts = [
        fact("seed", 124., "8A"),
        fact("no bpm", None, "8A"),
        fact("no key", 124., ""),
        fact("neither", None, ""),
        fact("clash", None, "2A"),
        fact("fits", 124., "8A"),
    ];
    let default = Options::default();
    let rules = Rules::default();
    let (ids, unknown) = found(&facts, &slots(&facts, &[Some(0), None]), 1, &default, rules);
    assert_eq!(ids, ["fits"]);
    assert_eq!((unknown.bpm, unknown.key), (2, 2));

    // A neighbour that says nothing asks nothing, and is named once.
    let plan = slots(&facts, &[Some(1), None, Some(2)]);
    let (ids, _) = found(&facts, &plan, 1, &default, rules);
    assert_eq!(ids, ["fits", "seed"]);
    let ago = [None; 6];
    let search = Search::new(&facts, &default, rules, &ago, None, &[]);
    assert_eq!(
        search.notes(&search.place(&plan, 1)),
        [
            "Slot 1 has no BPM, so it is not compared.",
            "Slot 3 has no key, so it is not compared."
        ]
    );
    // First and lonely slots.
    let alone = slots(&facts, &[None, None]);
    assert_eq!(found(&facts, &alone, 0, &default, rules).0.len(), 6);
    assert!(search.is_lonely(&search.place(&alone, 0)));
}

#[test]
fn both_sides_count_and_the_worse_one_most() {
    let facts = [
        fact("before", 124., "8A"),
        fact("after", 128., "8A"),
        fact("middle", 126., "8A"),
        fact("early", 125., "8A"),
        fact("too early", 124.5, "8A"),
    ];
    let plan = slots(&facts, &[Some(0), None, Some(1)]);
    let (ids, _) = found(&facts, &plan, 1, &Options::default(), Rules::default());
    assert_eq!(ids, ["middle", "early"]);
}

#[test]
fn with_nothing_asked_ratings_then_titles_decide() {
    let mut facts = vec![
        fact("b", None, ""),
        fact("a", None, ""),
        fact("z", None, ""),
    ];
    facts[2].rating = Some(4.);
    let plan = slots(&facts, &[None]);
    let (ids, _) = found(&facts, &plan, 0, &Options::default(), Rules::default());
    assert_eq!(ids, ["z", "a", "b"]);
}

#[test]
fn the_order_does_not_depend_on_the_input() {
    for seed in 0..20 {
        let mut random = Random::new(seed);
        let mut facts = random_facts(&mut random, 60);
        for fact in &mut facts {
            fact.title = "Same".into();
            *fact = fact.clone().folded();
        }
        let mut shuffled = facts.clone();
        for index in (1..shuffled.len()).rev() {
            shuffled.swap(index, random.below(index + 1));
        }
        let seed_id = facts[0].id.clone();
        let place = |facts: &[Fact]| {
            let at = facts.iter().position(|fact| fact.id == seed_id);
            let options = options(json!({"bpm": "any", "key": "off", "prefer": {"rating": true}}));
            found(facts, &slots(facts, &[at, None]), 1, &options, FREE).0
        };
        assert_eq!(place(&facts), place(&shuffled));
    }
}

/// Puts a loosening into the options or the rules, as a caller does.
fn apply(options: &Options, rules: Rules, change: &Value) -> (Options, Rules) {
    if !change["rules"].is_null() {
        return (options.clone(), rules.changed(&change["rules"]).unwrap());
    }
    let mut shown = options.show();
    for (field, value) in change["options"].as_object().unwrap() {
        match value.as_object() {
            Some(fields) => {
                for (inner, value) in fields {
                    shown[field][inner] = value.clone();
                }
            }
            None => shown[field] = value.clone(),
        }
    }
    (Options::parse(&shown).unwrap(), rules)
}

#[test]
fn loosening_admits_what_a_new_search_would() {
    let (mut singles, mut pairs) = (0, 0);
    for seed in 0..150 {
        let mut random = Random::new(seed);
        let facts = random_facts(&mut random, 40);
        let size = 1 + random.below(7);
        let plan = random_plan(&mut random, &facts, size);
        let index = random.below(size);
        let ago: Vec<_> = facts
            .iter()
            .map(|_| random.chance(40).then(|| random.below(4) as u32))
            .collect();
        let members: Vec<_> = facts.iter().map(|_| random.chance(70)).collect();
        let mut filters = json!({});
        if random.chance(30) {
            filters["genres"] = json!(["house"]);
        }
        if random.chance(30) {
            filters["tags"] = json!(["peak", "VOCAL"]);
        }
        if random.chance(30) {
            filters["bpm"] = json!({"min": 120, "max": 126.5});
        }
        if random.chance(30) {
            filters["energy"] = json!({"min": 4});
        }
        if random.chance(30) {
            filters["addedFrom"] = json!("2026-05-01");
        }
        let in_playlist = random.chance(30);
        if in_playlist {
            filters["playlistId"] = json!("p");
        }
        let bpm = [json!(0), json!(1.5), json!(3), json!(8), json!("any")];
        let key = ["strict", "loose", "off"][random.below(3)];
        let options = options(json!({
            "bpm": bpm[random.below(5)],
            "halfDouble": random.chance(50),
            "key": key,
            "filters": filters,
        }));
        let rules = Rules {
            no_repeats: random.chance(70),
            artist_spacing: random.below(4) as u32,
            skip_sessions: random.below(4) as u32,
        };
        let run = |options: &Options, rules: Rules| {
            let members = options.filters.playlist.as_ref().map(|_| &members[..]);
            let search = Search::new(&facts, options, rules, &ago, members, &[]);
            search.find(&search.place(&plan, index), &search.uses(&plan))
        };
        let now = run(&options, rules);
        let search = Search::new(&facts, &options, rules, &ago, None, &[]);
        let steps = search.steps();
        let gains = |changes: &[&Value]| {
            let (options, rules) = changes
                .iter()
                .fold((options.clone(), rules), |(options, rules), change| {
                    apply(&options, rules, change)
                });
            run(&options, rules).tracks.len() - now.tracks.len()
        };
        let expected: Vec<_> = steps
            .iter()
            .map(|step| (json!(step.label), json!(gains(&[&step.change]))))
            .filter(|(_, adds)| *adds != 0)
            .collect();
        let shown: Vec<_> = now
            .loosen
            .single
            .iter()
            .map(|step| (step["label"].clone(), step["adds"].clone()))
            .collect();
        assert_eq!(shown, expected, "{seed}");
        singles += shown.len();
        if shown.is_empty() {
            let mut most = 0;
            for (index, one) in steps.iter().enumerate() {
                for other in &steps[index + 1..] {
                    most = most.max(gains(&[&one.change, &other.change]));
                }
            }
            let pair = now.loosen.pair;
            assert_eq!(
                pair.as_ref().map_or(json!(0), |pair| pair["adds"].clone()),
                most
            );
            if let Some(pair) = pair {
                let changes = [&pair["changes"][0], &pair["changes"][1]];
                assert_eq!(gains(&changes), most, "{seed}");
                pairs += 1;
            }
        } else {
            assert_eq!(now.loosen.pair, None);
        }
    }
    assert!(singles > 200 && pairs > 3, "{singles} {pairs}");
}

#[test]
fn artists_keep_their_distance_over_empty_slots() {
    let mut facts = vec![
        fact("one", 124., "8A"),
        fact("two", 124., "8A"),
        fact("other", 124., "8A"),
        fact("nameless", 124., "8A"),
    ];
    for (fact, credit) in facts.iter_mut().zip([Some(0), Some(0), Some(1), None]) {
        fact.credit = credit;
    }
    for (tracks, index, allowed) in [
        (vec![Some(0), None, None, None], 3, 2),
        (vec![None, None, None, Some(0)], 0, 2),
        (vec![None, None, Some(0)], 1, 0),
    ] {
        let plan = slots(&facts, &tracks);
        for spacing in 0..4 {
            let rules = Rules {
                artist_spacing: spacing,
                ..Rules::default()
            };
            let (ids, _) = found(&facts, &plan, index, &Options::default(), rules);
            assert_eq!(ids.contains(&"two".into()), spacing <= allowed, "{spacing}");
            assert!(ids.contains(&"other".into()) && ids.contains(&"nameless".into()));
        }
    }
}

#[test]
fn filling_sees_what_it_chose_and_what_comes_later() {
    let facts = [
        fact("start", 120., "8A"),
        fact("end", 126., "8A"),
        fact("a", 120., "8A"),
        fact("b", 123., "8A"),
        fact("c", 121., "8A"),
    ];
    let mut plan = slots(&facts, &[Some(0), None, None, Some(1), None]);
    let default = Options::default();
    let ago = [None; 5];
    let search = Search::new(&facts, &default, Rules::default(), &ago, None, &[]);
    let chosen = search.fill(&mut plan, &[1, 2, 4]);
    // “a” is the closest to the start, only “b” is also near the end, and nothing is left
    // for the last slot: “c” is five away.
    assert_eq!(chosen, [Some(2), Some(3), None]);
    let found = search.find(&search.place(&plan, 4), &search.uses(&plan));
    let loosen = found.loosen;
    assert_eq!(
        loosen.sentence(),
        "No track fits here. “Allow repeats” would let in 2."
    );
    assert_eq!(plan.cells[4].who, Who::Empty);
}

#[test]
fn filling_puts_in_what_a_suggestion_puts_first() {
    let curve = template(Shape::PeaksAndValleys, 20, 90).unwrap();
    let (mut filled, mut left) = (0, 0);
    for seed in 0..60 {
        let mut random = Random::new(seed);
        let facts = random_facts(&mut random, 40);
        let mut plan = random_plan(&mut random, &facts, 12);
        plan.curve = Some(&curve);
        let rules = Rules {
            artist_spacing: random.below(4) as u32,
            ..Rules::default()
        };
        let options = options(json!({"prefer": {"genres": ["House"], "tags": ["Peak"]}}));
        let ago = vec![None; facts.len()];
        let search = Search::new(&facts, &options, rules, &ago, None, &[]);
        let before = plan.cells.clone();
        let holes: Vec<_> = (0..12)
            .filter(|&index| before[index].who == Who::Empty)
            .collect();
        let chosen = search.fill(&mut plan, &holes);
        plan.cells = before;
        for (&index, choice) in holes.iter().zip(chosen) {
            let found = search.find(&search.place(&plan, index), &search.uses(&plan));
            assert_eq!(choice.as_ref(), found.tracks.first(), "{seed}");
            if let Some(track) = choice {
                filled += 1;
                assert!(plan.cells.iter().all(|cell| cell.who != Who::Track(track)));
                plan.cells[index].who = Who::Track(track);
                plan.cells[index].credit = facts[track].credit;
            } else {
                left += 1;
            }
        }
    }
    assert!(filled > 20 && left > 5, "{filled} {left}");
}

#[test]
fn an_empty_slot_is_planned_with_room_for_the_others() {
    let curve = template(Shape::SlowBuild, 10, 100).unwrap();
    let facts = [fact("one", 124., "8A")];
    let mut plan = slots(&facts, &[Some(0), None, None, None]);
    plan.curve = Some(&curve);
    plan.overlap = 0.;
    let at = |fraction| set_curve::target_at(&curve, fraction) / 10.;
    assert_eq!(plan.target(&facts, 1), Some(at(0.375)));
    assert_eq!(plan.target(&facts, 3), Some(at(0.875)));
    // A filled slot is where the set shows it.
    assert_eq!(plan.target(&facts, 0), Some(at(0.5)));
}

#[test]
fn options_come_back_as_given_and_name_what_is_wrong() {
    let full = json!({
        "version": 1, "bpm": 2.5, "halfDouble": false, "key": "strict",
        "prefer": {"energy": false, "genres": ["Deep House"], "tags": ["Late"], "rating": true},
        "filters": {"genres": ["House"], "tags": [], "bpm": {"min": 120, "max": null},
            "energy": {"min": 3, "max": 7}, "playlistId": "p", "addedFrom": "2026-01-01",
            "addedTo": null},
    });
    assert_eq!(options(full.clone()).show(), full);
    assert_eq!(options(json!(null)), Options::default());
    assert_eq!(Options::default().show()["bpm"], 3);
    let names = options(json!({"prefer": {"genres": [" Deep  House", "deep house", ""]}}));
    assert_eq!(names.prefer.genres, ["Deep House"]);

    let bpm = "Enter a BPM difference from 0 to 50 with at most one decimal, or any.";
    for (wrong, message) in [
        (json!([]), "Suggestion options must be an object."),
        (json!({"tempo": 3}), "Unknown suggestion option: tempo."),
        (
            json!({"filters": {"mood": 3}}),
            "Unknown suggestion option: filters.mood.",
        ),
        (
            json!({"version": 2}),
            "These suggestion options need a newer version of OpenLib.",
        ),
        (json!({"bpm": 50.1}), bpm),
        (json!({"bpm": -1}), bpm),
        (json!({"bpm": 1.25}), bpm),
        (json!({"bpm": null}), bpm),
        (
            json!({"key": "soft"}),
            "Choose strict, loose or off for the key.",
        ),
        (
            json!({"halfDouble": 1}),
            "Half and double time must be on or off.",
        ),
        (
            json!({"prefer": {"tags": "Peak"}}),
            "Tags must be a list of names.",
        ),
        (
            json!({"filters": {"genres": vec!["x"; 101]}}),
            "Choose at most 100 genres.",
        ),
        (
            json!({"filters": {"energy": {"min": 0}}}),
            "Enter an energy range from 1 to 10 in whole numbers.",
        ),
        (
            json!({"filters": {"bpm": {"min": 130, "max": 120}}}),
            "The lowest BPM cannot be above the highest.",
        ),
        (
            json!({"filters": {"addedFrom": "2026-2-1"}}),
            "Enter the date as YYYY-MM-DD.",
        ),
        (
            json!({"filters": {"addedFrom": "2026-02-02", "addedTo": "2026-02-01"}}),
            "The first date cannot be after the last.",
        ),
    ] {
        let error = Options::parse(&wrong).unwrap_err();
        assert_eq!(error.to_string(), message, "{wrong}");
    }
}
