//! One macro for the enums that are stored as short text in SQLite and sent as JSON.

/// Declares a `Copy` enum whose variants map to fixed snake_case strings.
///
/// `as_str` gives the stored spelling, `parse` reads it back (plus any listed aliases),
/// and `ALL` lists every variant so a schema `CHECK` and the type cannot drift apart.
#[macro_export]
macro_rules! text_enum {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $( $(#[$vmeta:meta])* $variant:ident => $text:literal $(| $alias:literal)* ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
        #[serde(rename_all = "snake_case")]
        $vis enum $name {
            $( $(#[$vmeta])* $variant ),+
        }

        impl $name {
            pub const ALL: &'static [Self] = &[ $( Self::$variant ),+ ];

            pub fn as_str(self) -> &'static str {
                match self {
                    $( Self::$variant => $text ),+
                }
            }

            pub fn parse(raw: &str) -> Option<Self> {
                match raw {
                    $( $text $(| $alias)* => Some(Self::$variant), )+
                    _ => None,
                }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

#[cfg(test)]
mod tests {
    text_enum! {
        /// Test-only enum.
        pub enum Sample {
            First => "first" | "1st",
            SecondOne => "second_one",
        }
    }

    #[test]
    fn stored_text_round_trips_and_matches_the_json_spelling() {
        for v in Sample::ALL {
            assert_eq!(Sample::parse(v.as_str()), Some(*v));
            let json = serde_json::to_string(v).unwrap();
            assert_eq!(json, format!("\"{}\"", v.as_str()));
        }
        assert_eq!(Sample::parse("1st"), Some(Sample::First));
        assert_eq!(Sample::parse("third"), None);
        assert_eq!(Sample::SecondOne.to_string(), "second_one");
    }
}
