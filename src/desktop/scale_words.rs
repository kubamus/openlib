//! What a star and an energy level mean, as the table, Track details, the filters and VoiceOver
//! say it. The user can change the words. See `ui/scales.slint`.

use openlib::library::{ENERGY_WORDS, RATING_WORDS};
use serde_json::Value;
use slint::{ComponentHandle, SharedString};

use super::{
    MainWindow, Scales,
    workspace::{array, model, string},
};

#[derive(Clone, Debug, PartialEq)]
struct Word {
    name: String,
    sentence: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ScaleWords {
    /// From one star to five.
    rating: Vec<Word>,
    /// Two levels each, from 1–2 to 9–10.
    energy: Vec<Word>,
}

impl Default for ScaleWords {
    fn default() -> Self {
        let words = |standard: &[(&str, &str)]| {
            let word = |&(name, sentence): &(&str, &str)| Word {
                name: name.into(),
                sentence: sentence.into(),
            };
            standard.iter().map(word).collect()
        };
        Self { rating: words(&RATING_WORDS), energy: words(&ENERGY_WORDS) }
    }
}

impl ScaleWords {
    /// From the library, which has filled in what the user left alone.
    pub(super) fn read(saved: &Value) -> Self {
        let words = |id: &str| -> Vec<Word> {
            let word = |saved: &Value| Word {
                name: string(saved, "name").into(),
                sentence: string(saved, "sentence").into(),
            };
            array(&saved[id]).iter().map(word).collect()
        };
        let read = Self { rating: words("rating"), energy: words("energy") };
        if read.rating.len() == 5 && read.energy.len() == 5 { read } else { Self::default() }
    }

    fn star(&self, stars: usize) -> &Word {
        &self.rating[stars.clamp(1, 5) - 1]
    }

    fn level(&self, level: usize) -> &Word {
        &self.energy[(level.clamp(1, 10) - 1) / 2]
    }

    fn star_tip(&self, stars: usize) -> String {
        let word = self.star(stars);
        let unit = if stars == 1 { "star" } else { "stars" };
        format!("{stars} {unit} · {} — {}", word.name, word.sentence)
    }

    fn level_tip(&self, level: usize) -> String {
        let word = self.level(level);
        format!("Energy {level} · {} — {}", word.name, word.sentence)
    }

    pub(super) fn publish(&self, ui: &MainWindow) {
        let view = ui.global::<Scales>();
        let list = |words: Vec<String>| model(words.into_iter().map(SharedString::from).collect());
        view.set_rating_names(list((1..=5).map(|step| self.star(step).name.clone()).collect()));
        view.set_rating_sentences(list((1..=5).map(|step| self.star(step).sentence.clone()).collect()));
        view.set_rating_tips(list((1..=5).map(|step| self.star_tip(step)).collect()));
        view.set_energy_names(list((1..=10).map(|step| self.level(step).name.clone()).collect()));
        view.set_energy_sentences(list((1..=10).map(|step| self.level(step).sentence.clone()).collect()));
        view.set_energy_tips(list((1..=10).map(|step| self.level_tip(step)).collect()));
        let line = |steps: String, word: &Word| format!("\n{steps}  {} — {}", word.name, word.sentence);
        let rating: String = self.rating.iter().enumerate()
            .map(|(index, word)| line((index + 1).to_string(), word))
            .collect();
        view.set_rating_help(format!("How well your crowd knows it{rating}").into());
        let energy: String = self.energy.iter().enumerate()
            .map(|(index, word)| line(format!("{}–{}", index * 2 + 1, index * 2 + 2), word))
            .collect();
        view.set_energy_help(format!("What it does to the floor{energy}").into());
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_step_says_its_number_name_and_sentence() {
        let words = ScaleWords::default();
        assert_eq!(words.star_tip(4), "4 stars · Hit — Most recognize it quickly.");
        assert_eq!(words.star_tip(1), "1 star · Deep cut — Few will recognize it.");
        assert_eq!(words.level_tip(7), "Energy 7 · High energy — Intense dancing, a busy floor.");
        let names: Vec<_> = (1..=10).map(|level| words.level(level).name.as_str()).collect();
        assert_eq!(names[..4], ["Chill", "Chill", "Warm-up", "Warm-up"]);
        assert_eq!(names[8..], ["Peak", "Peak"]);
        // Nothing useful in the library, so the standard.
        assert_eq!(ScaleWords::read(&json!({"rating": []})), words);
    }
}
