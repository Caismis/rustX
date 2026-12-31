use proptest::test_runner::{Config, RngSeed};

pub(crate) enum Tier {
    Pure,
    Io,
    Runtime,
}

impl Tier {
    fn cases(&self, full: bool) -> u32 {
        let fast = match self {
            Self::Pure => 128,
            Self::Io => 16,
            Self::Runtime => 4,
        };
        if full { fast * 4 } else { fast }
    }

    pub(crate) fn config(&self) -> Config {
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
