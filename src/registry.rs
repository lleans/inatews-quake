//! ISC's registry of seismic stations: one ZIP file of 2 MB with a table of 20 MB, all stations on earth that ever
//! were. It is unpacked and read while it arrives, so that it is never in memory as a whole.

use flate2::{Decompress, FlushDecompress, Status};

use crate::feeds::Bad;
use crate::parse::{is_code, num, on_earth, parts, short_place};
use crate::stations::{Entries, Entry};
use crate::time::{Ms, parse_utc};

/// BMKG's network.
const NETWORK: &str = "IA";
/// The table has 19.7 MB, and its longest line 185 bytes.
const MAX_TABLE: u64 = 60_000_000;
const MAX_LINE: usize = 2_000;

/// Takes the file in pieces of any size.
pub struct Reader {
    now: Ms,
    /// The file's own heading, until all of it is here.
    heading: Vec<u8>,
    table: Option<Decompress>,
    whole: bool,
    /// The start of a line whose end is not here yet.
    line: Vec<u8>,
    found: Entries,
}

impl Reader {
    pub fn new(now: Ms) -> Self {
        Self {
            now,
            heading: Vec::new(),
            table: None,
            whole: false,
            line: Vec::new(),
            found: Entries::new(),
        }
    }

    pub fn read(&mut self, piece: &[u8]) -> Result<(), Bad> {
        if self.table.is_some() {
            return self.unpack(piece);
        }
        self.heading.extend_from_slice(piece);
        let Some(start) = heading_length(&self.heading)? else {
            return Ok(());
        };
        self.table = Some(Decompress::new(false));
        let heading = std::mem::take(&mut self.heading);
        self.unpack(heading.get(start..).unwrap_or_default())
    }

    fn unpack(&mut self, mut packed: &[u8]) -> Result<(), Bad> {
        let mut text = vec![0; 64 * 1024];
        while !self.whole {
            let table = self.table.as_mut().ok_or(Bad::Unreadable)?;
            let (read, written) = (table.total_in(), table.total_out());
            let status = table
                .decompress(packed, &mut text, FlushDecompress::None)
                .map_err(|_| Bad::Unreadable)?;
            let (read, written) = (table.total_in() - read, table.total_out() - written);
            if table.total_out() > MAX_TABLE {
                return Err(Bad::Unreadable);
            }
            self.whole = status == Status::StreamEnd;
            packed = packed.get(read as usize..).unwrap_or_default();
            self.lines(text.get(..written as usize).unwrap_or_default())?;
            if read == 0 && written == 0 {
                break; // the rest is in the next piece
            }
        }
        Ok(())
    }

    fn lines(&mut self, text: &[u8]) -> Result<(), Bad> {
        for part in text.split_inclusive(|b| *b == b'\n') {
            if self.line.is_empty() && part.ends_with(b"\n") {
                self.station(part);
                continue;
            }
            if self.line.len() + part.len() > MAX_LINE {
                return Err(Bad::Unreadable);
            }
            self.line.extend_from_slice(part);
            if part.ends_with(b"\n") {
                let line = std::mem::take(&mut self.line);
                self.station(&line);
            }
        }
        Ok(())
    }

    /// `IA,AAFM ,  -8.2734, 124.7230,  830,,,     2020-10-01T00:00:00Z,,Station Type MR, Alor Selatan, Alor, NTT`:
    /// network, station, latitude, longitude, elevation, channel, location, open, close and site, if it has one. One
    /// line per channel.
    fn station(&mut self, line: &[u8]) {
        if !line.starts_with(NETWORK.as_bytes()) {
            return;
        }
        let line = String::from_utf8_lossy(line);
        let cells: Vec<&str> = line.splitn(10, ',').map(str::trim).collect();
        let [NETWORK, code, lat, lon, _, _, _, open, close, site @ ..] = cells.as_slice() else {
            return;
        };
        let place = num(lat)
            .zip(num(lon))
            .and_then(|(lat, lon)| on_earth(lat, lon, 4));
        let (Some((lat, lon)), Some(since)) = (place, parse_utc(open)) else {
            return;
        };
        let closed = parse_utc(close).is_some_and(|end| end < self.now);
        // a station that moved is there twice
        let newer = self.found.get(*code).is_none_or(|had| had.since <= since);
        if is_code(code) && !closed && newer {
            let name = site.first().map_or(String::new(), |site| named(site));
            self.found.insert(
                code.to_string(),
                Entry {
                    name,
                    lat,
                    lon,
                    since,
                },
            );
        }
    }

    /// BMKG's stations that are open.
    pub fn finish(mut self) -> Result<Entries, Bad> {
        if !self.whole {
            return Err(Bad::Unreadable);
        }
        let line = std::mem::take(&mut self.line);
        self.station(&line);
        if self.found.is_empty() {
            return Err(Bad::NoRecords);
        }
        Ok(self.found)
    }
}

/// How long the heading of the file inside the ZIP is, once all of it is here.
fn heading_length(zip: &[u8]) -> Result<Option<usize>, Bad> {
    let Some((fixed, _)) = zip.split_first_chunk::<30>() else {
        return Ok(None);
    };
    let [b'P', b'K', 3, 4, _, _, _, _, 8, 0, .., n0, n1, x0, x1] = *fixed else {
        return Err(Bad::Unreadable); // no ZIP, or not packed the usual way
    };
    let length =
        fixed.len() + usize::from(u16::from_le_bytes([n0, n1])) + usize::from(u16::from_le_bytes([x0, x1]));
    Ok((zip.len() >= length).then_some(length))
}

/// "Station Type MR, Alor Selatan, Alor, NTT" without what is no part of the name.
fn named(site: &str) -> String {
    let site = site.strip_prefix("Station ").unwrap_or(site).trim_start();
    let site = match site.strip_prefix("Type ") {
        Some(rest) => rest
            .trim_start()
            .split_once([',', ' '])
            .map_or("", |(_, name)| name),
        None => site,
    };
    short_place(parts(site).collect::<Vec<_>>().join(", "))
}

#[cfg(test)]
pub mod tests;
