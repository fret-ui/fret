use crate::calendar_data::CalendarData;

impl CalendarData {
    pub(crate) fn week_start(&self, locale: &str) -> u8 {
        let mut tags = locale.split(['-', '_']).peekable();
        let alpha = |s: &str| s.bytes().all(|c| c.is_ascii_alphabetic());
        let language = tags.next().unwrap_or_default();
        if !(2..=8).contains(&language.len()) || !alpha(language) {
            // Includes private-use-only tags.
            return self.first_day_of_week();
        }
        if language.len() <= 3 {
            for _ in 0..3 {
                if tags.next_if(|s| s.len() == 3 && alpha(s)).is_none() {
                    break;
                }
            }
        }
        tags.next_if(|s| s.len() == 4 && alpha(s));
        let mut day = self.first_day_of_week();
        if let Some(region) = tags.next_if(|s| {
            (s.len() == 2 && alpha(s)) || (s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit()))
        }) {
            let mut code = [0; 3];
            let code = &mut code[..region.len()];
            code.copy_from_slice(region.as_bytes());
            code.make_ascii_uppercase();
            day = Self::territory_first_day(code);
        }
        let alnum = |s: &str| s.bytes().all(|b| b.is_ascii_alphanumeric());
        while tags
            .next_if(|s| {
                alnum(s)
                    && ((5..=8).contains(&s.len())
                        || (s.len() == 4 && s.as_bytes()[0].is_ascii_digit()))
            })
            .is_some()
        {}
        let mut seen = 0u128;
        let mut override_day = None;
        while let Some(singleton) = tags.next() {
            if singleton.len() != 1 || !alnum(singleton) {
                return day;
            }
            if singleton.eq_ignore_ascii_case("x") {
                break;
            }
            let bit = 1u128 << (singleton.as_bytes()[0].to_ascii_lowercase() - b'0');
            if seen & bit != 0 || tags.peek().is_none_or(|s| s.len() < 2) {
                return day;
            }
            seen |= bit;
            let unicode = singleton.eq_ignore_ascii_case("u");
            while let Some(tag) = tags.next_if(|s| s.len() != 1) {
                if !(2..=8).contains(&tag.len()) || !alnum(tag) {
                    return day;
                }
                if unicode && tag.eq_ignore_ascii_case("fw") {
                    let Some(value) = tags.next_if(|s| s.len() >= 3) else {
                        return day;
                    };
                    if override_day.is_some() || tags.peek().is_some_and(|s| s.len() > 2) {
                        return day;
                    }
                    override_day = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]
                        .iter()
                        .position(|name| value.eq_ignore_ascii_case(name))
                        .map(|i| i as u8);
                }
            }
        }
        override_day.unwrap_or(day)
    }
}
