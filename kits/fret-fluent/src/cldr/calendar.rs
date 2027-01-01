//! Gregorian calendar labels projected from Unicode CLDR 48.0.0.

/// Localized Gregorian calendar labels and the locale's week start.
#[derive(Debug)]
pub struct CalendarData {
    locale: &'static str,
    weekdays_short: [&'static str; 7],
    weekdays_full: [&'static str; 7],
    months: [&'static str; 12],
    am: &'static str,
    pm: &'static str,
    eras: [&'static str; 2],
    first_day_of_week: u8,
}

impl CalendarData {
    /// Builds a locale table from Monday-first weekdays and January-first months.
    /// The day periods are ordered AM then PM, and the week start must be in `0..7`.
    pub const fn new(
        locale: &'static str,
        weekdays_short: [&'static str; 7],
        weekdays_full: [&'static str; 7],
        months: [&'static str; 12],
        day_periods: [&'static str; 2],
        eras: [&'static str; 2],
        first_day_of_week: u8,
    ) -> Option<Self> {
        if first_day_of_week >= 7 {
            return None;
        }
        let [am, pm] = day_periods;
        Some(Self {
            locale,
            weekdays_short,
            weekdays_full,
            months,
            am,
            pm,
            eras,
            first_day_of_week,
        })
    }

    /// Language and region identifying this calendar data.
    pub const fn locale(&self) -> &'static str {
        self.locale
    }

    /// Abbreviated weekday names from Monday through Sunday.
    pub const fn weekdays_short(&self) -> &[&'static str; 7] {
        &self.weekdays_short
    }

    /// Full weekday names from Monday through Sunday.
    pub const fn weekdays_full(&self) -> &[&'static str; 7] {
        &self.weekdays_full
    }

    /// Month names from January through December.
    pub const fn months(&self) -> &[&'static str; 12] {
        &self.months
    }

    /// Day period label for times before noon.
    pub const fn am(&self) -> &'static str {
        self.am
    }

    /// Day period label for noon and later times.
    pub const fn pm(&self) -> &'static str {
        self.pm
    }

    /// Gregorian era abbreviations in BCE, CE order.
    pub const fn eras(&self) -> &[&'static str; 2] {
        &self.eras
    }

    /// Zero-based weekday index with Monday at zero.
    pub const fn first_day_of_week(&self) -> u8 {
        self.first_day_of_week
    }

    /// Resolves the case-insensitive primary language, falling back to `en-US`.
    pub fn for_locale(locale: &str) -> &'static Self {
        let primary = language(locale);
        CALENDARS
            .iter()
            .find(|data| language(data.locale).eq_ignore_ascii_case(primary))
            .unwrap_or(&CALENDARS[0])
    }
}

pub(super) fn language(locale: &str) -> &str {
    locale.split(['-', '_']).next().unwrap_or_default()
}

impl CalendarData {
    /// CLDR first day (Monday = 0) for an uppercase territory, including the world default.
    pub fn territory_first_day(region: &[u8]) -> u8 {
        match region {
            b"MV" => 4,
            b"AF" | b"BH" | b"DJ" | b"DZ" | b"EG" | b"IQ" | b"IR" | b"JO" | b"KW" | b"LY"
            | b"OM" | b"QA" | b"SD" | b"SY" => 5,
            b"AG" | b"AS" | b"BD" | b"BR" | b"BS" | b"BT" | b"BW" | b"BZ" | b"CA" | b"CO"
            | b"DM" | b"DO" | b"ET" | b"GT" | b"GU" | b"HK" | b"HN" | b"ID" | b"IL" | b"IN"
            | b"IS" | b"JM" | b"JP" | b"KE" | b"KH" | b"KR" | b"LA" | b"MH" | b"MM" | b"MO"
            | b"MT" | b"MX" | b"MZ" | b"NI" | b"NP" | b"PA" | b"PE" | b"PH" | b"PK" | b"PR"
            | b"PT" | b"PY" | b"SA" | b"SG" | b"SV" | b"TH" | b"TT" | b"TW" | b"UM" | b"US"
            | b"VE" | b"VI" | b"WS" | b"YE" | b"ZA" | b"ZW" => 6,
            _ => 0,
        }
    }
}

static CALENDARS: &[CalendarData] = &[
    CalendarData {
        locale: "en-US",
        weekdays_short: ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"],
        weekdays_full: [
            "Monday",
            "Tuesday",
            "Wednesday",
            "Thursday",
            "Friday",
            "Saturday",
            "Sunday",
        ],
        months: [
            "January",
            "February",
            "March",
            "April",
            "May",
            "June",
            "July",
            "August",
            "September",
            "October",
            "November",
            "December",
        ],
        am: "AM",
        pm: "PM",
        eras: ["BC", "AD"],
        first_day_of_week: 6,
    },
    #[cfg(feature = "locale-zh-cn")]
    CalendarData {
        locale: "zh-CN",
        weekdays_short: ["周一", "周二", "周三", "周四", "周五", "周六", "周日"],
        weekdays_full: [
            "星期一",
            "星期二",
            "星期三",
            "星期四",
            "星期五",
            "星期六",
            "星期日",
        ],
        months: [
            "一月",
            "二月",
            "三月",
            "四月",
            "五月",
            "六月",
            "七月",
            "八月",
            "九月",
            "十月",
            "十一月",
            "十二月",
        ],
        am: "上午",
        pm: "下午",
        eras: ["公元前", "公元"],
        first_day_of_week: 0,
    },
    #[cfg(feature = "locale-ja-jp")]
    CalendarData {
        locale: "ja-JP",
        weekdays_short: ["月", "火", "水", "木", "金", "土", "日"],
        weekdays_full: [
            "月曜日",
            "火曜日",
            "水曜日",
            "木曜日",
            "金曜日",
            "土曜日",
            "日曜日",
        ],
        months: [
            "1月", "2月", "3月", "4月", "5月", "6月", "7月", "8月", "9月", "10月", "11月", "12月",
        ],
        am: "午前",
        pm: "午後",
        eras: ["紀元前", "西暦"],
        first_day_of_week: 6,
    },
    #[cfg(feature = "locale-de-de")]
    CalendarData {
        locale: "de-DE",
        weekdays_short: ["Mo.", "Di.", "Mi.", "Do.", "Fr.", "Sa.", "So."],
        weekdays_full: [
            "Montag",
            "Dienstag",
            "Mittwoch",
            "Donnerstag",
            "Freitag",
            "Samstag",
            "Sonntag",
        ],
        months: [
            "Januar",
            "Februar",
            "März",
            "April",
            "Mai",
            "Juni",
            "Juli",
            "August",
            "September",
            "Oktober",
            "November",
            "Dezember",
        ],
        am: "AM",
        pm: "PM",
        eras: ["v. Chr.", "n. Chr."],
        first_day_of_week: 0,
    },
    #[cfg(feature = "locale-fr-fr")]
    CalendarData {
        locale: "fr-FR",
        weekdays_short: ["lun.", "mar.", "mer.", "jeu.", "ven.", "sam.", "dim."],
        weekdays_full: [
            "lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi", "dimanche",
        ],
        months: [
            "janvier",
            "février",
            "mars",
            "avril",
            "mai",
            "juin",
            "juillet",
            "août",
            "septembre",
            "octobre",
            "novembre",
            "décembre",
        ],
        am: "AM",
        pm: "PM",
        eras: ["av. J.-C.", "ap. J.-C."],
        first_day_of_week: 0,
    },
    #[cfg(feature = "locale-es-es")]
    CalendarData {
        locale: "es-ES",
        weekdays_short: ["lun", "mar", "mié", "jue", "vie", "sáb", "dom"],
        weekdays_full: [
            "lunes",
            "martes",
            "miércoles",
            "jueves",
            "viernes",
            "sábado",
            "domingo",
        ],
        months: [
            "enero",
            "febrero",
            "marzo",
            "abril",
            "mayo",
            "junio",
            "julio",
            "agosto",
            "septiembre",
            "octubre",
            "noviembre",
            "diciembre",
        ],
        am: "a.\u{202f}m.",
        pm: "p.\u{202f}m.",
        eras: ["a. C.", "d. C."],
        first_day_of_week: 0,
    },
    #[cfg(feature = "locale-ar-eg")]
    CalendarData {
        locale: "ar-EG",
        weekdays_short: [
            "الاثنين",
            "الثلاثاء",
            "الأربعاء",
            "الخميس",
            "الجمعة",
            "السبت",
            "الأحد",
        ],
        weekdays_full: [
            "الاثنين",
            "الثلاثاء",
            "الأربعاء",
            "الخميس",
            "الجمعة",
            "السبت",
            "الأحد",
        ],
        months: [
            "يناير",
            "فبراير",
            "مارس",
            "أبريل",
            "مايو",
            "يونيو",
            "يوليو",
            "أغسطس",
            "سبتمبر",
            "أكتوبر",
            "نوفمبر",
            "ديسمبر",
        ],
        am: "ص",
        pm: "م",
        eras: ["ق.م", "م"],
        first_day_of_week: 5,
    },
];
