//! Gregorian calendar labels projected from Unicode CLDR 48.0.0.

#[derive(Debug)]
pub struct CalendarData {
    pub locale: &'static str,
    pub weekdays_short: [&'static str; 7],
    pub weekdays_full: [&'static str; 7],
    pub months: [&'static str; 12],
    pub am: &'static str,
    pub pm: &'static str,
    /// Gregorian era abbreviations in BCE, CE order.
    pub eras: [&'static str; 2],
    /// Zero-based weekday index with Monday at zero.
    pub first_day_of_week: u8,
}

impl CalendarData {
    // Resolve the territory even when the label language feature is disabled.
    pub fn week_start(&self, locale: &str) -> u8 {
        let mut tags = locale.split(['-', '_']).skip(1).peekable();
        if tags.peek().is_some_and(|s| s.len() == 4) {
            tags.next();
        } // script
        let mut day = self.first_day_of_week;
        if let Some(region) = tags.next_if(|s| s.len() == 2) {
            let mut code = [0; 2];
            code.copy_from_slice(region.as_bytes());
            code.make_ascii_uppercase();
            day = match &code {
                b"MV" => 4,
                b"AF" | b"AE" | b"BH" | b"DJ" | b"DZ" | b"EG" | b"IQ" | b"IR" | b"JO" | b"KW"
                | b"LY" | b"OM" | b"QA" | b"SA" | b"SD" | b"SY" | b"YE" => 5,
                b"US" | b"CA" | b"JP" | b"BR" | b"IL" | b"TW" | b"HK" | b"IN" | b"KR" | b"MX"
                | b"ID" | b"PH" | b"SG" | b"TH" | b"PT" | b"ZA" | b"AG" | b"AS" | b"BD" | b"BS"
                | b"BT" | b"BW" | b"BZ" | b"CO" | b"DM" | b"DO" | b"ET" | b"GT" | b"GU" | b"HN"
                | b"JM" | b"KE" | b"KH" | b"LA" | b"MH" | b"MM" | b"MO" | b"MT" | b"MZ" | b"NI"
                | b"NP" | b"PA" | b"PE" | b"PK" | b"PR" | b"PY" | b"SV" | b"TT" | b"UM" | b"VE"
                | b"VI" | b"WS" | b"ZW" => 6,
                b"GB" | b"AU" | b"DE" | b"FR" | b"CN" | b"ES" | b"IT" | b"NL" | b"SE" | b"RU"
                | b"NZ" | b"IE" | b"CH" | b"AT" | b"NO" | b"FI" | b"DK" | b"BE" | b"PL" | b"CZ"
                | b"UA" | b"TR" | b"VN" | b"GR" | b"HU" | b"RO" | b"AD" | b"AI" | b"AL" | b"AM"
                | b"AR" | b"AX" | b"AZ" | b"BA" | b"BG" | b"BM" | b"BN" | b"BY" | b"CL" | b"CR"
                | b"CY" | b"EC" | b"EE" | b"GE" | b"HR" | b"IS" | b"KG" | b"KZ" | b"LB" | b"LI"
                | b"LK" | b"LT" | b"LU" | b"LV" | b"MC" | b"MD" | b"ME" | b"MK" | b"MN" | b"MU"
                | b"MY" | b"NG" | b"RE" | b"RS" | b"SI" | b"SK" | b"SM" | b"TJ" | b"TM" | b"UY"
                | b"UZ" | b"VA" => 0,
                _ => day,
            };
        }
        let mut unicode = false;
        while let Some(tag) = tags.next() {
            if tag.eq_ignore_ascii_case("x") {
                break;
            }
            if tag.len() == 1 {
                unicode = tag.eq_ignore_ascii_case("u");
            } else if unicode && tag.eq_ignore_ascii_case("fw") {
                if let Some(value) = tags.next()
                    && tags.peek().is_none_or(|next| next.len() <= 2)
                    && let Some(index) = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]
                        .iter()
                        .position(|name| value.eq_ignore_ascii_case(name))
                {
                    return index as u8;
                }
                break;
            }
        }
        day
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
