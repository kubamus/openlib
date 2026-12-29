use super::*;

/// A unit vector in the plane of the first two dimensions.
fn at(degrees: f64) -> Vec<f32> {
    let mut vector = vec![0.; DIMENSIONS];
    let (sin, cos) = degrees.to_radians().sin_cos();
    (vector[0], vector[1]) = (cos as f32, sin as f32);
    vector
}

fn near(one: f64, other: f64) -> bool {
    (one - other).abs() < 1e-5
}

#[test]
fn products_and_means_are_plain() {
    let one: Vec<f32> = (0..19).map(|value| value as f32).collect();
    assert_eq!(dot(&one, &one), 2109.);
    assert!(near(dot(&at(0.), &at(60.)), 0.5));
    let mean = mean([at(0.).as_slice(), &at(90.)]).unwrap();
    assert!(near(f64::from(mean[0]), 0.5) && near(f64::from(mean[1]), 0.5));
    assert!(near(norm(&unit(&mean)), 1.));
    assert_eq!(unit(&[0.; 4]), [0.; 4]);
    assert!(super::mean([]).is_none());
}

#[test]
fn stored_vectors_are_checked() {
    let vector = at(30.);
    assert_eq!(from_bytes(&to_bytes(&vector)).unwrap(), vector);
    assert!(from_bytes(&to_bytes(&vector)[4..]).is_none());
    for factor in [0.04, 1.01, f32::NAN, f32::INFINITY] {
        let wrong: Vec<_> = vector.iter().map(|value| value * factor).collect();
        assert!(from_bytes(&to_bytes(&wrong)).is_none(), "{factor}");
    }
}

#[test]
fn positions_are_half_spreads_from_the_middle() {
    let scale = Scale::standard();
    let steps = |steps: f64| -> Positions {
        scale.positions(&std::array::from_fn(|axis| {
            scale.median[axis] + steps * scale.spread[axis] / 2.
        }))
    };
    assert_eq!(steps(0.), [0; AXES]);
    assert_eq!(steps(1.4), [1; AXES]);
    assert_eq!(steps(-1.6), [-2; AXES]);
    assert_eq!(steps(40.), [5; AXES]);
    assert_eq!(steps(-40.), [-5; AXES]);
    let vibes: Vec<_> = poles(&[-2, 1, 2, -1, 5, -5, 0]).collect();
    assert_eq!(vibes, ["dark", "hard", "organic", "melodic"]);
}

#[test]
fn a_score_is_the_product_with_its_direction() {
    let direction = &DIRECTIONS[DIMENSIONS..2 * DIMENSIONS];
    let scores = scores(&unit(direction));
    assert!(near(scores[1], norm(direction)));
    assert!(scores[1] > scores[0]);
}

#[test]
fn a_fitted_scale_follows_the_library_but_never_gets_too_narrow() {
    let tracks: Vec<Scores> = (0..=100)
        .map(|index| {
            let mut scores = [0.3; AXES];
            scores[0] = f64::from(index) / 100.;
            scores
        })
        .collect();
    let scale = Scale::fit(&tracks);
    assert!(near(scale.median[0], 0.5) && near(scale.spread[0], 0.5 / 1.349));
    assert!(near(scale.median[1], 0.3) && near(scale.spread[1], 0.1394 / 2.));
    assert!(scale.valid());
    // Between two tracks.
    assert!(near(Scale::fit(&tracks[..2]).median[0], 0.005));
    assert_eq!(Scale::fit(&[]), Scale::standard());
}

#[test]
fn ids_name_a_way_along_an_axis_or_a_custom_vibe() {
    assert_eq!(Vibe::parse("dark"), Some(Vibe::Pole(0, -1)));
    assert_eq!(Vibe::parse("hypnotic"), Some(Vibe::Pole(6, 1)));
    assert_eq!(Vibe::parse("custom:a"), Some(Vibe::Custom("custom:a")));
    for wrong in ["", "Dark", "custom:", "sad"] {
        assert_eq!(Vibe::parse(wrong), None, "{wrong}");
    }
    let parse = |id| Vibe::parse(id).unwrap();
    assert!(parse("dark").opposite(parse("bright")));
    assert!(!parse("dark").opposite(parse("dark")) && !parse("dark").opposite(parse("hard")));
}

#[test]
fn examples_teach_a_centre_and_a_cut() {
    let units = [at(0.), at(10.), at(20.)];
    let units: Vec<_> = units.iter().map(Vec::as_slice).collect();
    let learned = Learned::from(&units);
    assert!(near(dot(&learned.centre, &at(10.)), 1.));
    // The outer ones are 15 degrees from the middle of the others, the inner one is on it.
    let outer = 15_f64.to_radians().cos();
    for (cosine, expected) in learned.alone.iter().zip([outer, 1., outer]) {
        assert!(near(*cosine, expected));
    }
    let mean = (2. * outer + 1.) / 3.;
    let deviation = ((2. * (outer - mean).powi(2) + (1. - mean).powi(2)) / 3.).sqrt();
    assert!(near(learned.cut, mean - deviation) && near(learned.agreement(), mean));
    assert_eq!(learned.unlike().count(), 0);

    // Far apart, the cut stops at its floor and the odd one is named.
    let units = [at(0.), at(5.), at(10.), at(100.)];
    let units: Vec<_> = units.iter().map(Vec::as_slice).collect();
    let learned = Learned::from(&units);
    assert_eq!(learned.cut, LOWEST_CUT);
    assert_eq!(learned.unlike().collect::<Vec<_>>(), [3]);
    // Many that agree show up one that is only somewhat off.
    let mut units = vec![at(0.); 12];
    units.push(at(35.));
    let units: Vec<_> = units.iter().map(Vec::as_slice).collect();
    assert_eq!(Learned::from(&units).unlike().collect::<Vec<_>>(), [12]);
    let same = [units[0]; 3];
    assert_eq!(Learned::from(&same).unlike().count(), 0);
}

#[test]
fn examples_have_their_vibe_wherever_they_are() {
    let custom = |centre| Custom {
        id: "custom:a".into(),
        name: "A".into(),
        centre,
        cut: 0.9,
        examples: HashSet::from(["example".to_owned()]),
    };
    let customs = [custom(None), custom(Some(at(0.)))];
    let heard = |id: &str, degrees| Heard::new(id, &at(degrees), &Scale::standard(), &customs);
    assert!(heard("other", 20.).has_custom(1) && !heard("other", 30.).has_custom(1));
    assert!(heard("example", 90.).has_custom(1));
    assert!(!heard("example", 0.).has_custom(0));
}

#[test]
fn a_genre_needs_seven_of_ten_and_three_artists() {
    let units: Vec<_> = (0..12).map(|index| at(f64::from(index))).collect();
    let verdict = |label: &dyn Fn(usize) -> (usize, Option<usize>)| {
        let labelled: Vec<_> = units
            .iter()
            .enumerate()
            .map(|(index, unit)| Labelled {
                unit,
                genre: label(index).0,
                artist: label(index).1,
            })
            .collect();
        genre(&at(0.), &labelled)
    };
    // The two furthest do not vote.
    let found = verdict(&|index| (usize::from(index % 4 == 1 || index > 9), Some(index))).unwrap();
    assert_eq!((found.genre, found.support), (0, vec![0, 2, 3, 4, 6, 7, 8]));
    assert!(verdict(&|index| (usize::from(index < 4), Some(index))).is_none());
    assert!(verdict(&|index| (0, Some(index % 2))).is_none());
    assert!(verdict(&|index| (0, (index < 2).then_some(index))).is_none());
}

#[test]
fn made_up_sounds_land_where_they_should() {
    for positions in [[-4, 3, 1, -3, -3, 0, 3], [0; AXES]] {
        let vector = made_up(&positions);
        assert!(valid(&vector));
        assert_eq!(Scale::standard().positions(&scores(&vector)), positions);
    }
    // No sound is at all of these at once, but it is still one that can be saved.
    assert!(valid(&made_up(&[5, -5, 5, -5, 5, -5, 5])));
}
