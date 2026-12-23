//! Locations in files.

use bex_core::location::Location;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

/// A [`Location`] that can be saved. In the file it is readable text, `local:C:\Users\me`, that brings back exactly the
/// same place, also for names that aren't valid text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place(pub Location);

impl From<Location> for Place {
    fn from(location: Location) -> Self {
        Self(location)
    }
}

impl From<Place> for Location {
    fn from(place: Place) -> Self {
        place.0
    }
}

impl Serialize for Place {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&self.0.to_key())
    }
}

impl<'de> Deserialize<'de> for Place {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let key = String::deserialize(from)?;
        Location::from_key(&key)
            .map(Self)
            .ok_or_else(|| D::Error::custom(format!("{key:?} is not a place")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bex_core::location::ConnId;

    #[test]
    fn comes_back_the_same() {
        let s3 = Location::parse("s3://bucket/a b/")
            .unwrap()
            .with_conn(&ConnId::new("work"));
        for place in [
            Location::Home,
            Location::parse(r"\\nas\x\100%").unwrap(),
            Location::parse(r"C:\a.zip\b").unwrap(),
            s3,
        ] {
            let text = serde_json::to_string(&Place(place.clone())).unwrap();
            assert_eq!(
                serde_json::from_str::<Place>(&text).unwrap().0,
                place,
                "{text}"
            );
        }
        assert!(serde_json::from_str::<Place>("\"nonsense\"").is_err());
    }
}
