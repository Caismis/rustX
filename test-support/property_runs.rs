use proptest::test_runner::{Config, RngSeed};

pub enum Tier {
    Pure,
    Io,
    Runtime,
}

impl Tier {
    fn cases(&self, full: bool) -> u32 {
        match (self, full) {
            (Self::Pure, false) => 128,
            (Self::Pure, true) => 512,
            (Self::Io, false) => 16,
            (Self::Io, true) => 64,
            (Self::Runtime, false) => 4,
            (Self::Runtime, true) => 16,
        }
    }

    pub fn config(&self) -> Config {
        let full = std::env::var("VERIFICATION_PROFILE").as_deref() == Ok("full");
        proptest::test_runner::contextualize_config(Config {
            cases: self.cases(full),
            rng_seed: RngSeed::Fixed(757),
            ..Config::default()
        })
    }
}

#[test]
fn profiles_scale_by_cost() {
    for (tier, fast, full) in [
        (Tier::Pure, 128, 512),
        (Tier::Io, 16, 64),
        (Tier::Runtime, 4, 16),
    ] {
        assert_eq!(tier.cases(false), fast);
        assert_eq!(tier.cases(true), full);
    }
}
