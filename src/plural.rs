//! The form a number takes in a language, as `Plural-Forms` in the header of its file says.

/// How many forms there are, and the expression in C that picks one for `n`.
#[derive(Default)]
pub struct Plural {
    pub forms: usize,
    rule: String,
}

impl Plural {
    /// None where the header has no rule that can be read.
    pub fn of(header: &str) -> Option<Plural> {
        let mut lines = header.lines();
        let value = lines.find_map(|line| line.strip_prefix("Plural-Forms:"))?;
        let (forms, rule) = value.trim().strip_prefix("nplurals=")?.split_once(';')?;
        let rule = rule.trim().strip_prefix("plural=")?;
        let plural = Plural {
            forms: forms.trim().parse().ok()?,
            rule: rule.trim_end_matches(';').into(),
        };
        plural.form(0).is_some().then_some(plural)
    }

    pub fn form(&self, n: usize) -> Option<usize> {
        let mut rule = Rule {
            rest: &self.rule,
            n,
        };
        let form = rule.choice()?;
        (rule.rest.trim().is_empty() && form < self.forms).then_some(form)
    }
}

type Operator = (&'static str, fn(usize, usize) -> usize);

/// What the rules of Weblate and gettext use, the loosest first. Of two that begin alike the
/// longer comes first.
const OPERATORS: [&[Operator]; 5] = [
    &[("||", |a, b| usize::from(a != 0 || b != 0))],
    &[("&&", |a, b| usize::from(a != 0 && b != 0))],
    &[
        ("==", |a, b| usize::from(a == b)),
        ("!=", |a, b| usize::from(a != b)),
    ],
    &[
        ("<=", |a, b| usize::from(a <= b)),
        (">=", |a, b| usize::from(a >= b)),
        ("<", |a, b| usize::from(a < b)),
        (">", |a, b| usize::from(a > b)),
    ],
    &[("%", |a, b| a.checked_rem(b).unwrap_or(0))],
];

/// A rule read from left to right, worked out for `n` on the way.
struct Rule<'a> {
    rest: &'a str,
    n: usize,
}

impl Rule<'_> {
    fn choice(&mut self) -> Option<usize> {
        let condition = self.operation(0)?;
        if !self.eat("?") {
            return Some(condition);
        }
        let yes = self.choice()?;
        let no = self.eat(":").then(|| self.choice())??;
        Some(if condition != 0 { yes } else { no })
    }

    fn operation(&mut self, level: usize) -> Option<usize> {
        let Some(operators) = OPERATORS.get(level) else {
            return self.value();
        };
        let mut left = self.operation(level + 1)?;
        while let Some((_, apply)) = operators.iter().find(|(sign, _)| self.eat(sign)) {
            left = apply(left, self.operation(level + 1)?);
        }
        Some(left)
    }

    fn value(&mut self) -> Option<usize> {
        if self.eat("n") {
            return Some(self.n);
        }
        if self.eat("(") {
            let inner = self.choice()?;
            return self.eat(")").then_some(inner);
        }
        let end = self.rest.find(|c: char| !c.is_ascii_digit());
        let (number, rest) = self.rest.split_at(end.unwrap_or(self.rest.len()));
        self.rest = rest;
        number.parse().ok()
    }

    /// Whether `sign` comes next, which is then behind.
    fn eat(&mut self, sign: &str) -> bool {
        self.rest = self.rest.trim_start();
        let rest = self.rest.strip_prefix(sign);
        self.rest = rest.unwrap_or(self.rest);
        rest.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As Weblate writes them.
    const POLISH: &str = "nplurals=3; plural=n==1 ? 0 : n%10>=2 && n%10<=4 && \
                          (n%100<10 || n%100>=20) ? 1 : 2;";
    const ARABIC: &str = "nplurals=6; plural=n==0 ? 0 : n==1 ? 1 : n==2 ? 2 : n%100>=3 \
                          && n%100<=10 ? 3 : n%100>=11 ? 4 : 5;";

    fn plural(value: &str) -> Option<Plural> {
        Plural::of(&format!(
            "Language: xx\nPlural-Forms: {value}\nX-Generator: Weblate\n"
        ))
    }

    #[test]
    fn a_number_takes_the_form_of_the_rule() {
        for (language, value, expected) in [
            (
                "German",
                "nplurals=2; plural=(n != 1);",
                &[(0, 1), (1, 0), (2, 1), (101, 1)][..],
            ),
            (
                "French",
                "nplurals=2; plural=n > 1;",
                &[(0, 0), (1, 0), (2, 1), (100, 1)],
            ),
            ("Japanese", "nplurals=1; plural=0;", &[(0, 0), (7, 0)]),
            (
                "Polish",
                POLISH,
                &[
                    (0, 2),
                    (1, 0),
                    (2, 1),
                    (4, 1),
                    (5, 2),
                    (12, 2),
                    (14, 2),
                    (21, 2),
                    (22, 1),
                    (112, 2),
                    (122, 1),
                ],
            ),
            (
                "Arabic",
                ARABIC,
                &[
                    (0, 0),
                    (1, 1),
                    (2, 2),
                    (3, 3),
                    (10, 3),
                    (11, 4),
                    (99, 4),
                    (100, 5),
                    (102, 5),
                    (103, 3),
                    (111, 4),
                ],
            ),
        ] {
            let plural = plural(value).expect(language);
            for (n, form) in expected {
                assert_eq!(plural.form(*n), Some(*form), "{language}: {n}");
            }
        }
    }

    #[test]
    fn a_rule_that_does_not_read_is_none() {
        for value in [
            "",
            "nplurals=INTEGER; plural=EXPRESSION;",
            "nplurals=2;",
            "nplurals=2; plural=;",
            "nplurals=2; plural=n !=;",
            "nplurals=2; plural=(n != 1;",
            "nplurals=2; plural=n != 1);",
            "nplurals=2; plural=n > 1 ? 1;",
            "nplurals=2; plural=n & 1;",
            "nplurals=2; plural=n == 0 ? 2 : 1;",
        ] {
            assert!(plural(value).is_none(), "{value}");
        }
        assert!(Plural::of("Language: xx\n").is_none());
    }
}
