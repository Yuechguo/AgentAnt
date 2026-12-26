//! The site alias has exactly two approved reports. Never serialize the input
//! object wholesale: both the outer object and the window can contain raw data.

use std::path::Path;

use ant_ports::{Error, Result};
use serde::Deserialize;
use serde_json::json;

use crate::local::{hex_digest, regular_file};

// '@' in the local grant ev-12@r5 is not an ingest Id character.
pub const REVISION: &str = "ev-12:r5";

pub struct Report {
    pub asset_id: &'static str,
    pub locator: &'static str,
    approved: &'static str,
}

pub const REPORTS: [Report; 2] = [
    Report {
        asset_id: "full",
        locator: "full/summary.json",
        approved: "2d077fc061f93b503704890d276c5e7b33ec5b01a191ad0ccf448bd69a62d6a5",
    },
    Report {
        asset_id: "steady",
        locator: "steady/summary.json",
        approved: "e21f40885b93dda9a5581d9df3beca4a6f770d0b28f8b012e0535adf57e35369",
    },
];

// Unknown fields are deliberately discarded, never flattened or forwarded.
#[derive(Deserialize)]
struct Summary {
    run_id: String,
    revision: String,
    metric: String,
    window: Window,
    result: f64,
    limitations: String,
}

#[derive(Deserialize)]
struct Window {
    start_s: u64,
    end_s: u64,
}

impl Report {
    pub fn load(&self, root: &Path) -> Result<String> {
        let raw = regular_file(root, self.locator, 64 * 1024)?;
        let s: Summary = serde_json::from_slice(&raw).map_err(|_| Error::InvalidManifest)?;
        // Reconstruct the byte-pinned r5 layout, including the final LF. A
        // change to any approved value requires a *new* snapshot grant.
        let projection = format!(
            concat!(
                "{{\n  \"run_id\": {},\n  \"revision\": {},\n  \"metric\": {},\n",
                "  \"window\": {{\"start_s\": {}, \"end_s\": {}}},\n",
                "  \"result\": {},\n  \"limitations\": {}\n}}\n"
            ),
            json!(s.run_id),
            json!(s.revision),
            json!(s.metric),
            s.window.start_s,
            s.window.end_s,
            json!(s.result),
            json!(s.limitations)
        );
        if hex_digest(projection.as_bytes()) != self.approved {
            return Err(Error::StaleBatch);
        }
        Ok(projection)
    }
}
