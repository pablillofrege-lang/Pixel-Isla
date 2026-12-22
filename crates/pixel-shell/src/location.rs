//! The PC's position from the Windows location service, for the weather. It is
//! asked only when the user turned «Usar mi ubicación» on, by the short-lived
//! weather process; Windows shows its own permission if it needs one.

use windows::{Devices::Geolocation::Geolocator, Foundation::TimeSpan};

/// How long Windows may take to answer.
const WAIT_SECS: i64 = 10;
/// An answer this old (seconds) is good enough: the weather does not need more.
const MAX_AGE_SECS: i64 = 30 * 60;

fn span(secs: i64) -> TimeSpan {
    TimeSpan {
        Duration: secs * 10_000_000,
    }
}

/// `(latitude, longitude)`, or `None` if the service is off, denied or too slow.
#[must_use]
pub fn locate() -> Option<(f64, f64)> {
    let locator = Geolocator::new().ok()?;
    let position = locator
        .GetGeopositionAsyncWithAgeAndTimeout(span(MAX_AGE_SECS), span(WAIT_SECS))
        .ok()?
        .join()
        .ok()?;
    let point = position.Coordinate().ok()?.Point().ok()?.Position().ok()?;
    let valid = point.Latitude.abs() <= 90.0 && point.Longitude.abs() <= 180.0;
    valid.then_some((point.Latitude, point.Longitude))
}
