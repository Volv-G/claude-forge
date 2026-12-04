//! String-valued enums for fields that are strings on the wire and in the files: they
//! serialize to exactly the old strings, and a string this version doesn't know is kept in
//! `Other` (so old and newer files still load and are written back unchanged).

/// Define `enum $name { $Variant, ..., Other(String) }` that serializes as the given strings.
macro_rules! string_enum {
    ($(#[$meta:meta])* $vis:vis enum $name:ident { $($(#[$vmeta:meta])* $variant:ident = $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        $vis enum $name {
            $($(#[$vmeta])* $variant,)+
            /// A value this version doesn't know.
            Other(String),
        }

        impl $name {
            /// The wire string.
            pub fn as_str(&self) -> &str {
                match self {
                    $(Self::$variant => $text,)+
                    Self::Other(s) => s,
                }
            }
        }

        impl From<&str> for $name {
            fn from(s: &str) -> Self {
                match s {
                    $($text => Self::$variant,)+
                    other => Self::Other(other.to_string()),
                }
            }
        }

        impl From<String> for $name {
            fn from(s: String) -> Self {
                Self::from(s.as_str())
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl PartialEq<str> for $name {
            fn eq(&self, other: &str) -> bool {
                self.as_str() == other
            }
        }

        impl PartialEq<&str> for $name {
            fn eq(&self, other: &&str) -> bool {
                self.as_str() == *other
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(self.as_str())
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                Ok(Self::from(<String as serde::Deserialize>::deserialize(d)?))
            }
        }
    };
}

pub(crate) use string_enum;

#[cfg(test)]
mod tests {
    use crate::deliveries::DeliveryHow;
    use crate::model::{NoticeLevel, RunOrigin};
    use crate::questions::{AskerKind, Triage};
    use crate::triggers::OutcomeStatus;

    /// Every variant serializes to its old string and reads back; unknown strings survive.
    fn round_trip<T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug>(pairs: Vec<(T, &str)>) {
        for (v, s) in pairs {
            assert_eq!(serde_json::to_value(&v).unwrap(), serde_json::json!(s));
            assert_eq!(serde_json::from_value::<T>(serde_json::json!(s)).unwrap(), v);
        }
    }

    #[test]
    fn variants_round_trip_to_their_old_strings() {
        round_trip(vec![(NoticeLevel::Info, "info"), (NoticeLevel::Success, "success"), (NoticeLevel::Warning, "warning"), (NoticeLevel::Error, "error")]);
        round_trip(vec![(RunOrigin::User, "user"), (RunOrigin::Prime, "prime"), (RunOrigin::Trigger, "trigger"), (RunOrigin::Event, "event"), (RunOrigin::Backlog, "backlog")]);
        round_trip(vec![(Triage::Overseer, "overseer"), (Triage::Escalated, "escalated")]);
        round_trip(vec![(AskerKind::Prime, "prime"), (AskerKind::Agent, "agent"), (AskerKind::Backlog, "backlog")]);
        round_trip(vec![(DeliveryHow::Started, "started"), (DeliveryHow::Steered, "steered"), (DeliveryHow::Queued, "queued")]);
        round_trip(vec![
            (OutcomeStatus::Started, "started"),
            (OutcomeStatus::Delivered, "delivered"),
            (OutcomeStatus::Queued, "queued"),
            (OutcomeStatus::Skipped, "skipped"),
            (OutcomeStatus::Failed, "failed"),
        ]);
    }

    #[test]
    fn unknown_values_are_kept() {
        let v: RunOrigin = serde_json::from_value(serde_json::json!("api")).unwrap();
        assert_eq!(v, RunOrigin::Other("api".into()));
        assert_eq!(serde_json::to_value(&v).unwrap(), serde_json::json!("api"));
    }
}
