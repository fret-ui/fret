use super::{DriverElement, DriverErrorCode as Error, observe::Observation};
use fret_core::semantics::SemanticsRole;

enum Step<'a> {
    Key(&'a str),
    Id(&'a str),
    Label(&'a str),
    Role(SemanticsRole, Option<&'a str>),
    Part(&'a str, &'a str),
}

impl<'a> Step<'a> {
    fn parse(segment: &'a str) -> Result<Self, Error> {
        let (kind, name) = segment.split_once(':').ok_or(Error::InvalidSelector)?;
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::InvalidSelector);
        }
        Ok(match kind {
            "key" => Self::Key(name),
            "id" | "test_id" => Self::Id(name),
            "label" => Self::Label(name),
            "part" => {
                let (owner, part) = name.split_once("::").ok_or(Error::InvalidSelector)?;
                if owner.trim().is_empty() || part.trim().is_empty() || part.contains(':') {
                    return Err(Error::InvalidSelector);
                }
                Self::Part(owner.trim(), part.trim())
            }
            "role" => {
                let (role, label) = if let Some((role, label)) = name.split_once('[') {
                    let label = label
                        .strip_suffix(']')
                        .filter(|text| !text.is_empty() && !text.contains(['[', ']']))
                        .ok_or(Error::InvalidSelector)?;
                    (role.trim(), Some(label))
                } else {
                    (name, None)
                };
                Self::Role(
                    SemanticsRole::from_name(&role.to_ascii_lowercase())
                        .ok_or(Error::InvalidSelector)?,
                    label,
                )
            }
            _ => return Err(Error::InvalidSelector),
        })
    }

    fn matches(&self, element: &DriverElement, role: SemanticsRole) -> bool {
        match *self {
            Self::Key(key) => element.key.as_deref() == Some(key),
            Self::Id(id) => element.test_id.as_deref() == Some(id),
            Self::Label(label) => element.label.as_deref() == Some(label),
            Self::Role(expected, label) => {
                role == expected && (label.is_none() || element.label.as_deref() == label)
            }
            Self::Part(owner, part) => element
                .part
                .as_ref()
                .is_some_and(|(key, name)| key == owner && name == part),
        }
    }
}

impl Observation {
    pub fn query(&self, selector: &str) -> Result<usize, Error> {
        let mut matches = Vec::<usize>::new();
        let mut previous = vec![false; self.elements.len()];
        let mut scoped = previous.clone();
        let mut can_index = false;
        for (index, segment) in selector.split(">>").map(str::trim).enumerate() {
            if let Some(number) = segment.strip_prefix("nth=") {
                if !can_index || !number.bytes().all(|byte| byte.is_ascii_digit()) {
                    return Err(Error::InvalidSelector);
                }
                let nth = number
                    .parse::<usize>()
                    .map_err(|_| Error::InvalidSelector)?;
                matches.sort_by(|&left, &right| {
                    let left = self.elements[left].bounds;
                    let right = self.elements[right].bounds;
                    left[1]
                        .total_cmp(&right[1])
                        .then_with(|| left[0].total_cmp(&right[0]))
                });
                let selected = matches.get(nth).copied();
                matches.clear();
                matches.extend(selected);
                can_index = false;
                continue;
            }
            let step = Step::parse(segment)?;
            previous.fill(false);
            for token in matches.drain(..) {
                previous[token] = true;
            }
            for (token, element) in self.elements.iter().enumerate() {
                scoped[token] = element
                    .parent
                    .is_some_and(|parent| previous[parent] || scoped[parent]);
                if (index == 0 || scoped[token])
                    && step.matches(element, self.lease.targets[token].role)
                {
                    matches.push(token);
                }
            }
            can_index = true;
        }
        match matches.as_slice() {
            [token] => Ok(*token),
            [] => Err(Error::NoMatch),
            _ => Err(Error::Ambiguous),
        }
    }
}
