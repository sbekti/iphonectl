//! Making the phone report a location of our choosing, through the instruments service Xcode uses for the
//! same thing.
//!
//! The phone keeps the made-up location until it's told to stop, even after the connection that set it
//! closes, so any later connection can clear it.

use anyhow::{Context, Result};
use idevice::{
    ReadWrite,
    dvt::{location_simulation::LocationSimulationClient, remote_server::RemoteServerClient},
};

use crate::phone::Invalid;

pub type Instruments = RemoteServerClient<Box<dyn ReadWrite>>;

/// A place on Earth, in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Coordinate {
    pub latitude: f64,
    pub longitude: f64,
}

impl Coordinate {
    pub fn check(self) -> Result<()> {
        let Self { latitude, longitude } = self;
        if !(-90.0..=90.0).contains(&latitude) || !(-180.0..=180.0).contains(&longitude) {
            return Err(Invalid(
                "latitude goes from -90 to 90 degrees, and longitude from -180 to 180".into(),
            )
            .into());
        }
        Ok(())
    }
}

/// Makes the phone report `at` as its location, or with `None`, its real location again.
pub async fn simulate(instruments: &mut Instruments, at: Option<Coordinate>) -> Result<()> {
    let mut client = LocationSimulationClient::new(instruments)
        .await
        .context("couldn't open the phone's location simulation")?;
    match at {
        Some(Coordinate { latitude, longitude }) => {
            client.set(latitude, longitude).await.context("the iPhone didn't take the location")
        }
        None => client.clear().await.context("the iPhone didn't go back to its real location"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_places_that_dont_exist() {
        let at = |latitude, longitude| Coordinate { latitude, longitude }.check().is_ok();
        assert!(at(37.33, -122.01));
        assert!(at(-90.0, 180.0));
        assert!(!at(91.0, 0.0));
        assert!(!at(0.0, -180.5));
        assert!(!at(f64::NAN, 0.0));
    }
}
