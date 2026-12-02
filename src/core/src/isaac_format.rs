use crate::{
    atomic,
    local::{identity_for_bytes, system_time_ms},
    model::FileIdentity,
};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, path::Path, thread, time::Duration};

const REPENTANCE_MAGIC: &[u8; 16] = b"ISAACNGSAVE09R  ";
const REPENTANCE_MAGIC_10: &[u8; 16] = b"ISAACNGSAVE10R  ";
const MAX_SAVE_SIZE: usize = 32 * 1024 * 1024;
const BASE_SECTION_COUNT: u32 = 11;
const TRAILER_SIZE: usize = 8;
const REPENTANCE_ACHIEVEMENT_COUNT: usize = 638;
const REP_PLUS_ACHIEVEMENT_COUNT: usize = 642;
const REPENTANCE_COUNTER_COUNT: usize = 496;
const REP_PLUS_COUNTER_COUNT: usize = 523;
const REPENTANCE_SEC10_COUNT: usize = 80;
const REP_PLUS_10R_SEC10_COUNT: usize = 81;
const REP_PLUS_10R_SEC12_COUNT: usize = 37;
// Exact EventCounter::PROGRESSION_* ranges across all 34 characters (408 counters total).
// Non-progression stats in gaps (kills, streaks, Greed coin donations) stay untouched.
const PROGRESSION_COUNTER_RANGES: &[(usize, usize)] = &[
    (27, 110),
    (116, 157),
    (173, 186),
    (203, 211),
    (213, 384),
    (404, 490),
];
// Native Isaac may rewrite the three persistent files sequentially for about
// six seconds during cold startup. The UIKit startup gate is bounded at 25
// seconds, so allow up to 12 seconds for a complete, structurally valid
// observation before failing closed and continuing local play.
const STABLE_READ_ATTEMPTS: usize = 120;
const STABLE_READ_RETRY_DELAY: Duration = Duration::from_millis(100);

// Repentance uses this game-specific CRC lookup table. It shares the lower
// bits of the conventional CRC-32 table but is not interchangeable with zlib's
// CRC implementation. The checksum covers bytes 16..len-4 with seed
// 0xfedcba76 and is stored little-endian in the final four bytes.
const ISAAC_CRC_TABLE: [u32; 256] = [
    0x00000000, 0x09073096, 0x120E612C, 0x1B0951BA, 0xFF6DC419, 0xF66AF48F, 0xED63A535, 0xE46495A3,
    0xFEDB8832, 0xF7DCB8A4, 0xECD5E91E, 0xE5D2D988, 0x01B64C2B, 0x08B17CBD, 0x13B82D07, 0x1ABF1D91,
    0xFDB71064, 0xF4B020F2, 0xEFB97148, 0xE6BE41DE, 0x02DAD47D, 0x0BDDE4EB, 0x10D4B551, 0x19D385C7,
    0x036C9856, 0x0A6BA8C0, 0x1162F97A, 0x1865C9EC, 0xFC015C4F, 0xF5066CD9, 0xEE0F3D63, 0xE7080DF5,
    0xFB6E20C8, 0xF269105E, 0xE96041E4, 0xE0677172, 0x0403E4D1, 0x0D04D447, 0x160D85FD, 0x1F0AB56B,
    0x05B5A8FA, 0x0CB2986C, 0x17BBC9D6, 0x1EBCF940, 0xFAD86CE3, 0xF3DF5C75, 0xE8D60DCF, 0xE1D13D59,
    0x06D930AC, 0x0FDE003A, 0x14D75180, 0x1DD06116, 0xF9B4F4B5, 0xF0B3C423, 0xEBBA9599, 0xE2BDA50F,
    0xF802B89E, 0xF1058808, 0xEA0CD9B2, 0xE30BE924, 0x076F7C87, 0x0E684C11, 0x15611DAB, 0x1C662D3D,
    0xF6DC4190, 0xFFDB7106, 0xE4D220BC, 0xEDD5102A, 0x09B18589, 0x00B6B51F, 0x1BBFE4A5, 0x12B8D433,
    0x0807C9A2, 0x0100F934, 0x1A09A88E, 0x130E9818, 0xF76A0DBB, 0xFE6D3D2D, 0xE5646C97, 0xEC635C01,
    0x0B6B51F4, 0x026C6162, 0x196530D8, 0x1062004E, 0xF40695ED, 0xFD01A57B, 0xE608F4C1, 0xEF0FC457,
    0xF5B0D9C6, 0xFCB7E950, 0xE7BEB8EA, 0xEEB9887C, 0x0ADD1DDF, 0x03DA2D49, 0x18D37CF3, 0x11D44C65,
    0x0DB26158, 0x04B551CE, 0x1FBC0074, 0x16BB30E2, 0xF2DFA541, 0xFBD895D7, 0xE0D1C46D, 0xE9D6F4FB,
    0xF369E96A, 0xFA6ED9FC, 0xE1678846, 0xE860B8D0, 0x0C042D73, 0x05031DE5, 0x1E0A4C5F, 0x170D7CC9,
    0xF005713C, 0xF90241AA, 0xE20B1010, 0xEB0C2086, 0x0F68B525, 0x066F85B3, 0x1D66D409, 0x1461E49F,
    0x0EDEF90E, 0x07D9C998, 0x1CD09822, 0x15D7A8B4, 0xF1B33D17, 0xF8B40D81, 0xE3BD5C3B, 0xEABA6CAD,
    0xEDB88320, 0xE4BFB3B6, 0xFFB6E20C, 0xF6B1D29A, 0x12D54739, 0x1BD277AF, 0x00DB2615, 0x09DC1683,
    0x13630B12, 0x1A643B84, 0x016D6A3E, 0x086A5AA8, 0xEC0ECF0B, 0xE509FF9D, 0xFE00AE27, 0xF7079EB1,
    0x100F9344, 0x1908A3D2, 0x0201F268, 0x0B06C2FE, 0xEF62575D, 0xE66567CB, 0xFD6C3671, 0xF46B06E7,
    0xEED41B76, 0xE7D32BE0, 0xFCDA7A5A, 0xF5DD4ACC, 0x11B9DF6F, 0x18BEEFF9, 0x03B7BE43, 0x0AB08ED5,
    0x16D6A3E8, 0x1FD1937E, 0x04D8C2C4, 0x0DDFF252, 0xE9BB67F1, 0xE0BC5767, 0xFBB506DD, 0xF2B2364B,
    0xE80D2BDA, 0xE10A1B4C, 0xFA034AF6, 0xF3047A60, 0x1760EFC3, 0x1E67DF55, 0x056E8EEF, 0x0C69BE79,
    0xEB61B38C, 0xE266831A, 0xF96FD2A0, 0xF068E236, 0x140C7795, 0x1D0B4703, 0x060216B9, 0x0F05262F,
    0x15BA3BBE, 0x1CBD0B28, 0x07B45A92, 0x0EB36A04, 0xEAD7FFA7, 0xE3D0CF31, 0xF8D99E8B, 0xF1DEAE1D,
    0x1B64C2B0, 0x1263F226, 0x096AA39C, 0x006D930A, 0xE40906A9, 0xED0E363F, 0xF6076785, 0xFF005713,
    0xE5BF4A82, 0xECB87A14, 0xF7B12BAE, 0xFEB61B38, 0x1AD28E9B, 0x13D5BE0D, 0x08DCEFB7, 0x01DBDF21,
    0xE6D3D2D4, 0xEFD4E242, 0xF4DDB3F8, 0xFDDA836E, 0x19BE16CD, 0x10B9265B, 0x0BB077E1, 0x02B74777,
    0x18085AE6, 0x110F6A70, 0x0A063BCA, 0x03010B5C, 0xE7659EFF, 0xEE62AE69, 0xF56BFFD3, 0xFC6CCF45,
    0xE00AE278, 0xE90DD2EE, 0xF2048354, 0xFB03B3C2, 0x1F672661, 0x166016F7, 0x0D69474D, 0x046E77DB,
    0x1ED16A4A, 0x17D65ADC, 0x0CDF0B66, 0x05D83BF0, 0xE1BCAE53, 0xE8BB9EC5, 0xF3B2CF7F, 0xFAB5FFE9,
    0x1DBDF21C, 0x14BAC28A, 0x0FB39330, 0x06B4A3A6, 0xE2D03605, 0xEBD70693, 0xF0DE5729, 0xF9D967BF,
    0xE3667A2E, 0xEA614AB8, 0xF1681B02, 0xF86F2B94, 0x1C0BBE37, 0x150C8EA1, 0x0E05DF1B, 0x0702EF8D,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveEncoding {
    SteamCanonical,
    IosRawLz4,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalSave {
    pub bytes: Vec<u8>,
    pub encoding: SaveEncoding,
}

fn is_canonical_header(bytes: &[u8]) -> bool {
    bytes.starts_with(REPENTANCE_MAGIC) || bytes.starts_with(REPENTANCE_MAGIC_10)
}

/// Returns the normal Steam/Windows representation of a Repentance save.
///
/// Native iOS Isaac writes the complete normal save stream as a raw LZ4 block
/// (without an LZ4 frame header). Windows Isaac expects the decoded stream to
/// begin directly with `ISAACNGSAVE09R  ` or `ISAACNGSAVE10R  `. Steam
/// downloads are already in that decoded representation, and native iOS Isaac
/// accepts the `09R` representation.
pub fn is_rep_plus_save(bytes: &[u8]) -> bool {
    if bytes.len() < 32 {
        return false;
    }
    if bytes.starts_with(REPENTANCE_MAGIC_10) {
        return true;
    }
    if !bytes.starts_with(REPENTANCE_MAGIC) {
        return false;
    }
    let count = u32::from_le_bytes([bytes[28], bytes[29], bytes[30], bytes[31]]);
    count >= REP_PLUS_ACHIEVEMENT_COUNT as u32
}

fn is_progression_counter_index(idx: usize) -> bool {
    PROGRESSION_COUNTER_RANGES
        .iter()
        .any(|&(start, end)| (start..=end).contains(&idx))
}

fn normalize_progression_mark_for_rep(value: u32) -> u32 {
    // Rep+ stores completion bitmasks such as 3 (1|2) for Hard and 4/5/7 for Online co-op marks.
    // iOS 09R renders Delirium's post-it strictly for 1 (Normal) / 2 (Hard) and ignores 3/5/7.
    if matches!(value, 3..=15) {
        if (value & 2) != 0 { 2 } else { 1 }
    } else {
        value
    }
}

fn extract_progression_marks_from_sec2(sec2_payload: &[u8]) -> BTreeMap<u16, u32> {
    let mut marks = BTreeMap::new();
    for &(start, end) in PROGRESSION_COUNTER_RANGES {
        for idx in start..=end {
            let offset = idx * 4;
            let Some(slice) = sec2_payload.get(offset..offset + 4) else {
                break;
            };
            let val = u32::from_le_bytes(slice.try_into().expect("4-byte counter slice"));
            if matches!(val, 3..=15) {
                marks.insert(idx as u16, val);
            }
        }
    }
    marks
}

fn normalize_sec2_progression_marks(sec2_payload: &mut [u8]) -> bool {
    let mut changed = false;
    for &(start, end) in PROGRESSION_COUNTER_RANGES {
        for idx in start..=end {
            let offset = idx * 4;
            let Some(slice) = sec2_payload.get_mut(offset..offset + 4) else {
                break;
            };
            let val = u32::from_le_bytes(slice.try_into().expect("4-byte counter slice"));
            let normalized = normalize_progression_mark_for_rep(val);
            if normalized != val {
                slice.copy_from_slice(&normalized.to_le_bytes());
                changed = true;
            }
        }
    }
    changed
}

fn build_rep_09r_from_parsed(
    parsed: &ParsedSave<'_>,
    header_tag: [u8; 4],
    sec1_payload: &[u8],
    sec2_payload: &[u8],
    sec10_payload: &[u8],
    sec10_count: u32,
) -> Result<Vec<u8>> {
    let sec11 = parsed.sections.get(10).context("missing section 11")?;
    let mut out = Vec::with_capacity(20 + sec1_payload.len() + sec2_payload.len() + 2048);
    out.extend_from_slice(REPENTANCE_MAGIC);
    out.extend_from_slice(&header_tag);
    write_section(
        &mut out,
        1,
        REPENTANCE_ACHIEVEMENT_COUNT as u32,
        REPENTANCE_ACHIEVEMENT_COUNT as u32,
        sec1_payload,
    );
    write_section(
        &mut out,
        2,
        sec2_payload.len() as u32,
        (sec2_payload.len() / 4) as u32,
        sec2_payload,
    );
    for sec in &parsed.sections[2..9] {
        write_section(&mut out, sec.section_type, sec.block_size, sec.count, sec.payload);
    }
    write_section(
        &mut out,
        10,
        sec10_count.saturating_mul(4),
        sec10_count,
        sec10_payload,
    );
    write_section(&mut out, sec11.section_type, sec11.block_size, sec11.count, sec11.payload);
    out.extend_from_slice(&parsed.trailer_tag);

    let checksum = isaac_crc32(&out[16..], 0xfedc_ba76);
    out.extend_from_slice(&checksum.to_le_bytes());
    validate_canonical(&out)?;
    Ok(out)
}

pub fn convert_rep_plus_to_rep(bytes: &[u8]) -> Result<Vec<u8>> {
    let canonical = canonicalize_save(bytes)?;
    let data = &canonical.bytes;
    if !is_rep_plus_save(data) {
        return Ok(data.clone());
    }
    let parsed = parse_canonical(data)?;
    let sec1 = parsed.sections.first().context("missing section 1")?;
    let sec2 = parsed.sections.get(1).context("missing section 2")?;
    let sec10 = parsed.sections.get(9).context("missing section 10")?;
    let _ = parsed.sections.get(10).context("missing section 11")?;
    if sec1.payload.len() < REPENTANCE_ACHIEVEMENT_COUNT
        || sec2.payload.len() < REPENTANCE_COUNTER_COUNT * 4
    {
        bail!("save data truncated for Rep+ format");
    }

    let header_tag = if parsed.magic == *REPENTANCE_MAGIC_10 {
        [0_u8; 4]
    } else {
        parsed.header_tag
    };
    let mut sec2_out = sec2.payload[..REPENTANCE_COUNTER_COUNT * 4].to_vec();
    normalize_sec2_progression_marks(&mut sec2_out);

    let sec10_count = (sec10.count as usize)
        .min(REPENTANCE_SEC10_COUNT)
        .min(sec10.payload.len());

    build_rep_09r_from_parsed(
        &parsed,
        header_tag,
        &sec1.payload[..REPENTANCE_ACHIEVEMENT_COUNT],
        &sec2_out,
        &sec10.payload[..sec10_count],
        sec10_count as u32,
    )
}

/// Repairs an existing iOS `09R` save if Rep+ progression bitmasks (values `3..=15`) leaked into it.
pub fn normalize_rep_progression_marks(bytes: &[u8]) -> Result<Option<(Vec<u8>, RepPlusExtra)>> {
    let canonical = canonicalize_save(bytes)?;
    let parsed = parse_canonical(&canonical.bytes)?;
    let sec1 = parsed.sections.first().context("missing section 1")?;
    let sec2 = parsed.sections.get(1).context("missing section 2")?;
    let sec10 = parsed.sections.get(9).context("missing section 10")?;
    if parsed.magic != *REPENTANCE_MAGIC || is_rep_plus_save(&canonical.bytes) {
        return Ok(None);
    }

    let progression_marks = extract_progression_marks_from_sec2(sec2.payload);
    if progression_marks.is_empty() {
        return Ok(None);
    }

    let mut sec2_out = sec2.payload.to_vec();
    if !normalize_sec2_progression_marks(&mut sec2_out) {
        return Ok(None);
    }

    let out = build_rep_09r_from_parsed(
        &parsed,
        parsed.header_tag,
        sec1.payload,
        &sec2_out,
        sec10.payload,
        sec10.count,
    )?;
    Ok(Some((
        out,
        RepPlusExtra {
            progression_marks,
            ..Default::default()
        },
    )))
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RepPlusExtra {
    #[serde(default)]
    pub extra_achievements: Vec<u8>,
    #[serde(default)]
    pub extra_counters: Vec<u8>,
    #[serde(default)]
    pub is_rep_plus_10r: bool,
    #[serde(default)]
    pub header_tag_10r: Option<[u8; 4]>,
    #[serde(default)]
    pub sec10_extra: Vec<u8>,
    #[serde(default)]
    pub sec12_data: Vec<u8>,
    #[serde(default)]
    pub progression_marks: BTreeMap<u16, u32>,
}

impl RepPlusExtra {
    pub fn merge(&mut self, other: &RepPlusExtra) {
        if self.extra_achievements.len() < other.extra_achievements.len() {
            self.extra_achievements.resize(other.extra_achievements.len(), 0);
        }
        for (i, &byte) in other.extra_achievements.iter().enumerate() {
            self.extra_achievements[i] |= byte;
        }
        if self.extra_counters.len() < other.extra_counters.len() {
            self.extra_counters.resize(other.extra_counters.len(), 0);
        }
        for i in (0..other.extra_counters.len()).step_by(4) {
            if i + 4 <= other.extra_counters.len() && i + 4 <= self.extra_counters.len() {
                let old_val = u32::from_le_bytes(self.extra_counters[i..i + 4].try_into().unwrap());
                let new_val = u32::from_le_bytes(other.extra_counters[i..i + 4].try_into().unwrap());
                let max_val = old_val.max(new_val);
                self.extra_counters[i..i + 4].copy_from_slice(&max_val.to_le_bytes());
            }
        }
        self.is_rep_plus_10r |= other.is_rep_plus_10r;
        if let Some(tag) = other.header_tag_10r
            && (tag != [0; 4] || self.header_tag_10r.is_none())
        {
            self.header_tag_10r = Some(tag);
        }
        if self.sec10_extra.len() < other.sec10_extra.len() {
            self.sec10_extra.resize(other.sec10_extra.len(), 0);
        }
        for (i, &byte) in other.sec10_extra.iter().enumerate() {
            self.sec10_extra[i] |= byte;
        }
        if self.sec12_data.len() < other.sec12_data.len() {
            self.sec12_data.resize(other.sec12_data.len(), 0);
        }
        for (i, &byte) in other.sec12_data.iter().enumerate() {
            self.sec12_data[i] |= byte;
        }
        for (&idx, &val) in &other.progression_marks {
            let entry = self.progression_marks.entry(idx).or_insert(0);
            *entry |= val;
        }
    }
}

pub fn save_repplus_extra(support_dir: &Path, slot: u8, extra: &RepPlusExtra) -> Result<()> {
    let path = support_dir.join(format!("state/repplus_extra_slot{slot}.json"));
    let bytes = serde_json::to_vec_pretty(extra)?;
    atomic::write_bytes(&path, &bytes)
}

pub fn load_repplus_extra(support_dir: &Path, slot: u8) -> RepPlusExtra {
    let path = support_dir.join(format!("state/repplus_extra_slot{slot}.json"));
    if !path.exists() {
        return RepPlusExtra::default();
    }
    fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub fn extract_rep_plus_extra(bytes: &[u8]) -> Option<RepPlusExtra> {
    let canonical = canonicalize_save(bytes).ok()?;
    let data = &canonical.bytes;
    if !is_rep_plus_save(data) {
        return None;
    }
    let parsed = parse_canonical(data).ok()?;
    let sec1 = parsed.sections.first()?;
    let sec2 = parsed.sections.get(1)?;
    let sec10 = parsed.sections.get(9)?;
    let sec12 = parsed.sections.get(11);

    let extra_achievements = sec1
        .payload
        .get(REPENTANCE_ACHIEVEMENT_COUNT..)
        .unwrap_or(&[])
        .to_vec();
    let extra_counters = sec2
        .payload
        .get(REPENTANCE_COUNTER_COUNT * 4..)
        .unwrap_or(&[])
        .to_vec();
    let is_rep_plus_10r = parsed.magic == *REPENTANCE_MAGIC_10 || sec12.is_some();
    let header_tag_10r = is_rep_plus_10r.then_some(parsed.header_tag);
    let sec10_extra = sec10
        .payload
        .get(REPENTANCE_SEC10_COUNT..)
        .unwrap_or(&[])
        .to_vec();
    let sec12_data = sec12.map(|s| s.payload.to_vec()).unwrap_or_default();
    let progression_marks = extract_progression_marks_from_sec2(sec2.payload);

    Some(RepPlusExtra {
        extra_achievements,
        extra_counters,
        is_rep_plus_10r,
        header_tag_10r,
        sec10_extra,
        sec12_data,
        progression_marks,
    })
}

pub fn convert_rep_to_rep_plus_with_extra(
    bytes: &[u8],
    extra: &RepPlusExtra,
    steam_unlocked_ids: &[u32],
) -> Result<Vec<u8>> {
    let canonical = canonicalize_save(bytes)?;
    let data = canonical.bytes;
    let parsed = parse_canonical(&data)?;
    let sec1 = parsed.sections.first().context("missing section 1")?;
    let sec2 = parsed.sections.get(1).context("missing section 2")?;
    let sec10 = parsed.sections.get(9).context("missing section 10")?;
    let sec11 = parsed.sections.get(10).context("missing section 11")?;
    let sec12 = parsed.sections.get(11);

    if sec1.payload.len() < REPENTANCE_ACHIEVEMENT_COUNT
        || sec2.payload.len() < REPENTANCE_COUNTER_COUNT * 4
    {
        bail!("save data truncated for Repentance format");
    }

    let want_10r = extra.is_rep_plus_10r
        || parsed.magic == *REPENTANCE_MAGIC_10
        || sec12.is_some()
        || !extra.sec12_data.is_empty()
        || !extra.sec10_extra.is_empty()
        || sec10.payload.len() > REPENTANCE_SEC10_COUNT;

    let mut sec1_out = vec![0_u8; REP_PLUS_ACHIEVEMENT_COUNT];
    let copy_sec1 = sec1.payload.len().min(REP_PLUS_ACHIEVEMENT_COUNT);
    sec1_out[..copy_sec1].copy_from_slice(&sec1.payload[..copy_sec1]);
    for (i, &b) in extra.extra_achievements.iter().take(4).enumerate() {
        if b == 1 {
            sec1_out[REPENTANCE_ACHIEVEMENT_COUNT + i] = 1;
        }
    }
    for &id in steam_unlocked_ids {
        if (638..=641).contains(&id) {
            sec1_out[id as usize] = 1;
        }
    }
    // Defeating Mom (achievement 1) unlocks "Read Up!" / item descriptions (achievement 641)
    if sec1_out[1] == 1 {
        sec1_out[641] = 1;
    }

    let mut sec2_out = vec![0_u8; REP_PLUS_COUNTER_COUNT * 4];
    let copy_sec2 = sec2.payload.len().min(REP_PLUS_COUNTER_COUNT * 4);
    sec2_out[..copy_sec2].copy_from_slice(&sec2.payload[..copy_sec2]);
    let extra_cnt_base = REPENTANCE_COUNTER_COUNT * 4;
    for i in (0..extra.extra_counters.len().min(108)).step_by(4) {
        if i + 4 <= extra.extra_counters.len() && extra_cnt_base + i + 4 <= sec2_out.len() {
            let extra_val = u32::from_le_bytes(extra.extra_counters[i..i + 4].try_into().unwrap());
            let cur_val = u32::from_le_bytes(
                sec2_out[extra_cnt_base + i..extra_cnt_base + i + 4]
                    .try_into()
                    .unwrap(),
            );
            if extra_val > cur_val {
                sec2_out[extra_cnt_base + i..extra_cnt_base + i + 4]
                    .copy_from_slice(&extra_val.to_le_bytes());
            }
        }
    }
    for (&idx, &extra_bits) in &extra.progression_marks {
        let idx_usize = idx as usize;
        if is_progression_counter_index(idx_usize) && (idx_usize + 1) * 4 <= sec2_out.len() {
            let offset = idx_usize * 4;
            let cur_val = u32::from_le_bytes(sec2_out[offset..offset + 4].try_into().unwrap());
            let merged = cur_val | extra_bits;
            sec2_out[offset..offset + 4].copy_from_slice(&merged.to_le_bytes());
        }
    }

    let target_sec10_len = if want_10r {
        sec10
            .payload
            .len()
            .max(REP_PLUS_10R_SEC10_COUNT)
            .max(REPENTANCE_SEC10_COUNT + extra.sec10_extra.len())
    } else {
        sec10.payload.len()
    };
    let mut sec10_out = vec![0_u8; target_sec10_len];
    sec10_out[..sec10.payload.len()].copy_from_slice(sec10.payload);
    for (i, &b) in extra.sec10_extra.iter().enumerate() {
        if REPENTANCE_SEC10_COUNT + i < sec10_out.len() {
            sec10_out[REPENTANCE_SEC10_COUNT + i] |= b;
        }
    }

    let sec12_out = if want_10r {
        let base_sec12 = sec12.map(|s| s.payload).unwrap_or(&[]);
        let target_sec12_len = base_sec12
            .len()
            .max(extra.sec12_data.len())
            .max(REP_PLUS_10R_SEC12_COUNT);
        let mut buf = vec![0_u8; target_sec12_len];
        buf[..base_sec12.len()].copy_from_slice(base_sec12);
        for (i, &b) in extra.sec12_data.iter().enumerate() {
            buf[i] |= b;
        }
        Some(buf)
    } else {
        None
    };

    let target_magic = if want_10r {
        REPENTANCE_MAGIC_10
    } else {
        REPENTANCE_MAGIC
    };
    let target_header_tag = if want_10r {
        if parsed.magic == *REPENTANCE_MAGIC_10 && parsed.header_tag != [0; 4] {
            parsed.header_tag
        } else {
            extra.header_tag_10r.unwrap_or(parsed.header_tag)
        }
    } else {
        parsed.header_tag
    };

    let mut out = Vec::with_capacity(data.len() + 256);
    out.extend_from_slice(target_magic);
    out.extend_from_slice(&target_header_tag);
    write_section(
        &mut out,
        1,
        REP_PLUS_ACHIEVEMENT_COUNT as u32,
        REP_PLUS_ACHIEVEMENT_COUNT as u32,
        &sec1_out,
    );
    write_section(
        &mut out,
        2,
        (REP_PLUS_COUNTER_COUNT * 4) as u32,
        REP_PLUS_COUNTER_COUNT as u32,
        &sec2_out,
    );
    for sec in &parsed.sections[2..9] {
        write_section(&mut out, sec.section_type, sec.block_size, sec.count, sec.payload);
    }
    write_section(
        &mut out,
        10,
        (sec10_out.len() as u32).saturating_mul(4),
        sec10_out.len() as u32,
        &sec10_out,
    );
    write_section(&mut out, sec11.section_type, sec11.block_size, sec11.count, sec11.payload);
    if let Some(sec12_bytes) = sec12_out {
        write_section(
            &mut out,
            12,
            sec12_bytes.len() as u32,
            sec12_bytes.len() as u32,
            &sec12_bytes,
        );
    }
    out.extend_from_slice(&parsed.trailer_tag);
    let checksum = isaac_crc32(&out[16..], 0xfedc_ba76);
    out.extend_from_slice(&checksum.to_le_bytes());
    validate_canonical(&out)?;
    Ok(out)
}

pub fn convert_rep_to_rep_plus(bytes: &[u8]) -> Result<Vec<u8>> {
    convert_rep_to_rep_plus_with_extra(bytes, &RepPlusExtra::default(), &[])
}

pub fn canonicalize_save(input: &[u8]) -> Result<CanonicalSave> {
    if is_canonical_header(input) {
        validate_canonical(input)?;
        return Ok(CanonicalSave {
            bytes: input.to_vec(),
            encoding: SaveEncoding::SteamCanonical,
        });
    }

    let decoded = decode_raw_lz4(input)?;
    validate_canonical(&decoded)
        .context("iOS LZ4 stream did not decode to a valid Repentance save")?;
    Ok(CanonicalSave {
        bytes: decoded,
        encoding: SaveEncoding::IosRawLz4,
    })
}

pub fn canonical_identity_for_path(path: &Path) -> Result<FileIdentity> {
    let mut last_error = None;
    for attempt in 0..STABLE_READ_ATTEMPTS {
        match canonical_identity_for_path_once(path) {
            Ok(identity) => return Ok(identity),
            Err(error) => last_error = Some(error),
        }
        if attempt + 1 < STABLE_READ_ATTEMPTS {
            thread::sleep(STABLE_READ_RETRY_DELAY);
        }
    }
    Err(last_error.context("stable Isaac save read failed")?)
}

pub(crate) fn canonical_identity_for_path_once(path: &Path) -> Result<FileIdentity> {
    let before = fs::metadata(path).with_context(|| format!("stat {}", path.display()))?;
    if before.len() > MAX_SAVE_SIZE as u64 {
        bail!("Isaac save exceeds the safety limit");
    }
    let before_modified = before.modified().ok().and_then(system_time_ms);
    let raw = fs::read(path).with_context(|| format!("read {}", path.display()))?;
    let after = fs::metadata(path).with_context(|| format!("restat {}", path.display()))?;
    let after_modified = after.modified().ok().and_then(system_time_ms);
    if before.len() != after.len()
        || raw.len() as u64 != after.len()
        || before_modified != after_modified
    {
        bail!("Isaac save changed while it was being read");
    }
    let canonical = canonicalize_save(&raw)?;
    let mut identity = identity_for_bytes(&canonical.bytes);
    identity.modified_unix_ms = after_modified;
    Ok(identity)
}

fn decode_raw_lz4(input: &[u8]) -> Result<Vec<u8>> {
    if input.is_empty() || input.len() > MAX_SAVE_SIZE {
        bail!("invalid iOS LZ4 save size");
    }

    let mut output = Vec::with_capacity(input.len().saturating_mul(2).min(MAX_SAVE_SIZE));
    let mut cursor = 0usize;
    while cursor < input.len() {
        let token = input[cursor];
        cursor += 1;

        let literal_length = extended_length(input, &mut cursor, usize::from(token >> 4))?;
        let literal_end = cursor
            .checked_add(literal_length)
            .context("LZ4 literal length overflow")?;
        if literal_end > input.len()
            || output
                .len()
                .checked_add(literal_length)
                .is_none_or(|size| size > MAX_SAVE_SIZE)
        {
            bail!("LZ4 literal is outside the bounded save stream");
        }
        output.extend_from_slice(&input[cursor..literal_end]);
        cursor = literal_end;

        // A final literal-only sequence ends exactly at the input boundary.
        if cursor == input.len() {
            break;
        }
        let offset_end = cursor.checked_add(2).context("LZ4 offset overflow")?;
        if offset_end > input.len() {
            bail!("truncated LZ4 match offset");
        }
        let offset = usize::from(u16::from_le_bytes([input[cursor], input[cursor + 1]]));
        cursor = offset_end;
        if offset == 0 || offset > output.len() {
            bail!("invalid LZ4 match offset");
        }

        let base_match = usize::from(token & 0x0f);
        let match_length = extended_length(input, &mut cursor, base_match)?
            .checked_add(4)
            .context("LZ4 match length overflow")?;
        if output
            .len()
            .checked_add(match_length)
            .is_none_or(|size| size > MAX_SAVE_SIZE)
        {
            bail!("LZ4 match exceeds the bounded save stream");
        }
        for _ in 0..match_length {
            let value = output[output.len() - offset];
            output.push(value);
        }
    }
    Ok(output)
}

fn extended_length(input: &[u8], cursor: &mut usize, base: usize) -> Result<usize> {
    if base != 15 {
        return Ok(base);
    }
    let mut length = base;
    loop {
        let extension = *input.get(*cursor).context("truncated LZ4 length")?;
        *cursor += 1;
        length = length
            .checked_add(usize::from(extension))
            .context("LZ4 length overflow")?;
        if extension != u8::MAX {
            return Ok(length);
        }
    }
}

struct SectionSlice<'a> {
    section_type: u32,
    block_size: u32,
    count: u32,
    payload: &'a [u8],
}

struct ParsedSave<'a> {
    magic: [u8; 16],
    header_tag: [u8; 4],
    sections: Vec<SectionSlice<'a>>,
    trailer_tag: [u8; 4],
}

fn write_section(out: &mut Vec<u8>, section_type: u32, block_size: u32, count: u32, payload: &[u8]) {
    out.extend_from_slice(&section_type.to_le_bytes());
    out.extend_from_slice(&block_size.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(payload);
}

fn parse_canonical(bytes: &[u8]) -> Result<ParsedSave<'_>> {
    if bytes.len() > MAX_SAVE_SIZE || !is_canonical_header(bytes) || bytes.len() < 20 + TRAILER_SIZE {
        bail!("invalid Repentance save header or size");
    }
    let magic: [u8; 16] = bytes[..16].try_into().expect("16-byte magic");
    let header_tag: [u8; 4] = bytes[16..20].try_into().expect("4-byte header tag");
    let mut cursor = 20usize;
    let mut sections = Vec::with_capacity(12);

    for expected_type in 1..=BASE_SECTION_COUNT {
        let section_type = read_u32(bytes, &mut cursor)?;
        let block_size = read_u32(bytes, &mut cursor)?;
        let count = read_u32(bytes, &mut cursor)?;
        if section_type != expected_type {
            bail!("unexpected Repentance save section {section_type}");
        }

        if section_type == 11 {
            if count != 4 {
                bail!("unexpected Repentance bestiary section count");
            }
            let payload_start = cursor;
            let mut bestiary_payload_size = 0usize;
            for expected_subtype in [4_u32, 2, 3, 1] {
                let subtype = read_u32(bytes, &mut cursor)?;
                let encoded_count = read_u32(bytes, &mut cursor)? as usize;
                if subtype != expected_subtype || !encoded_count.is_multiple_of(4) {
                    bail!("invalid Repentance bestiary subsection");
                }
                bestiary_payload_size = bestiary_payload_size
                    .checked_add(encoded_count)
                    .context("Repentance bestiary size overflow")?;
                advance(bytes, &mut cursor, encoded_count.checked_mul(2))?;
            }
            if bestiary_payload_size != block_size as usize {
                bail!("Repentance bestiary section size mismatch");
            }
            sections.push(SectionSlice {
                section_type,
                block_size,
                count,
                payload: &bytes[payload_start..cursor],
            });
            continue;
        }

        let body_size = match section_type {
            1 => Some(block_size as usize),
            2 | 3 | 8 | 9 => (count as usize).checked_mul(4),
            4..=7 | 10 => Some(count as usize),
            _ => None,
        }
        .context("Repentance section size overflow")?;
        let payload_start = cursor;
        advance(bytes, &mut cursor, Some(body_size))?;
        sections.push(SectionSlice {
            section_type,
            block_size,
            count,
            payload: &bytes[payload_start..cursor],
        });
    }

    if magic == *REPENTANCE_MAGIC_10
        && bytes
            .len()
            .checked_sub(cursor)
            .is_some_and(|rem| rem > TRAILER_SIZE)
    {
        let section_type = read_u32(bytes, &mut cursor)?;
        let block_size = read_u32(bytes, &mut cursor)?;
        let count = read_u32(bytes, &mut cursor)?;
        if section_type != 12 {
            bail!("unexpected Repentance save section {section_type}");
        }
        if block_size != count && block_size != count.saturating_mul(4) {
            bail!("unexpected Repentance section 12 header");
        }
        let payload_start = cursor;
        advance(bytes, &mut cursor, Some(count as usize))?;
        sections.push(SectionSlice {
            section_type,
            block_size,
            count,
            payload: &bytes[payload_start..cursor],
        });
    }

    if bytes.len().checked_sub(cursor) != Some(TRAILER_SIZE) {
        bail!("unexpected data after Repentance save sections");
    }
    let trailer_tag: [u8; 4] = bytes[cursor..cursor + 4]
        .try_into()
        .expect("four-byte trailer tag");
    let checksum_offset = bytes.len() - 4;
    let stored = u32::from_le_bytes(
        bytes[checksum_offset..]
            .try_into()
            .expect("four-byte checksum slice"),
    );
    let computed = isaac_crc32(&bytes[16..checksum_offset], 0xfedc_ba76);
    if stored != computed {
        bail!("Repentance save checksum mismatch");
    }
    Ok(ParsedSave {
        magic,
        header_tag,
        sections,
        trailer_tag,
    })
}

fn validate_canonical(bytes: &[u8]) -> Result<()> {
    parse_canonical(bytes).map(|_| ())
}

fn isaac_crc32(bytes: &[u8], start: u32) -> u32 {
    let mut crc = !start;
    for byte in bytes {
        let index = usize::from(*byte ^ crc as u8);
        crc = (crc >> 8) ^ ISAAC_CRC_TABLE[index];
    }
    !crc
}

#[cfg(test)]
pub(crate) fn write_valid_checksum_for_tests(bytes: &mut [u8]) {
    let checksum_offset = bytes.len() - 4;
    let checksum = isaac_crc32(&bytes[16..checksum_offset], 0xfedc_ba76);
    bytes[checksum_offset..].copy_from_slice(&checksum.to_le_bytes());
}

fn read_u32(bytes: &[u8], cursor: &mut usize) -> Result<u32> {
    let end = cursor.checked_add(4).context("save offset overflow")?;
    let raw: [u8; 4] = bytes
        .get(*cursor..end)
        .context("truncated Repentance save")?
        .try_into()
        .expect("four-byte slice");
    *cursor = end;
    Ok(u32::from_le_bytes(raw))
}

fn advance(bytes: &[u8], cursor: &mut usize, amount: Option<usize>) -> Result<()> {
    let end = cursor
        .checked_add(amount.context("save section size overflow")?)
        .context("save offset overflow")?;
    if end > bytes.len() {
        bail!("truncated Repentance save section");
    }
    *cursor = end;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canonical_fixture() -> Vec<u8> {
        let mut bytes = REPENTANCE_MAGIC.to_vec();
        bytes.extend_from_slice(&0x1234_5678_u32.to_le_bytes());
        for section in 1_u32..=10 {
            bytes.extend_from_slice(&section.to_le_bytes());
            bytes.extend_from_slice(&0_u32.to_le_bytes());
            bytes.extend_from_slice(&0_u32.to_le_bytes());
        }
        bytes.extend_from_slice(&11_u32.to_le_bytes());
        bytes.extend_from_slice(&0_u32.to_le_bytes());
        bytes.extend_from_slice(&4_u32.to_le_bytes());
        for subtype in [4_u32, 2, 3, 1] {
            bytes.extend_from_slice(&subtype.to_le_bytes());
            bytes.extend_from_slice(&0_u32.to_le_bytes());
        }
        bytes.extend_from_slice(&[0_u8; TRAILER_SIZE]);
        write_valid_checksum_for_tests(&mut bytes);
        bytes
    }

    fn literal_only_lz4(bytes: &[u8]) -> Vec<u8> {
        let mut encoded = vec![0xf0];
        let mut remaining = bytes.len() - 15;
        while remaining >= 255 {
            encoded.push(255);
            remaining -= 255;
        }
        encoded.push(remaining as u8);
        encoded.extend_from_slice(bytes);
        encoded
    }

    #[test]
    fn accepts_canonical_steam_representation() {
        let fixture = canonical_fixture();
        let result = canonicalize_save(&fixture).unwrap();
        assert_eq!(result.encoding, SaveEncoding::SteamCanonical);
        assert_eq!(result.bytes, fixture);
    }

    #[test]
    fn decodes_ios_raw_lz4_to_canonical_representation() {
        let fixture = canonical_fixture();
        let result = canonicalize_save(&literal_only_lz4(&fixture)).unwrap();
        assert_eq!(result.encoding, SaveEncoding::IosRawLz4);
        assert_eq!(result.bytes, fixture);
    }

    #[test]
    fn rejects_invalid_or_unbounded_lz4() {
        assert!(canonicalize_save(&[0x00, 0x00, 0x00]).is_err());
        assert!(canonicalize_save(&[0xf0]).is_err());
    }

    #[test]
    fn rejects_structurally_valid_save_with_bad_checksum() {
        let mut fixture = canonical_fixture();
        fixture[20] ^= 1;
        assert!(canonicalize_save(&fixture).is_err());
    }

    #[test]
    #[ignore = "requires a private user-supplied save fixture"]
    fn validates_private_external_fixture() {
        let path = std::env::var("ISAAC_SAVE_FIXTURE")
            .expect("set ISAAC_SAVE_FIXTURE to a private .dat path outside the repository");
        let input = fs::read(path).unwrap();
        let canonical = canonicalize_save(&input).unwrap();
        assert!(canonical.bytes.starts_with(REPENTANCE_MAGIC));
    }

    #[test]
    fn roundtrip_rep_and_rep_plus_conversion() {
        let mut rep = REPENTANCE_MAGIC.to_vec();
        rep.extend_from_slice(&0x1234_5678_u32.to_le_bytes());
        // Sec 1
        rep.extend_from_slice(&1_u32.to_le_bytes());
        rep.extend_from_slice(&638_u32.to_le_bytes());
        rep.extend_from_slice(&638_u32.to_le_bytes());
        rep.extend_from_slice(&vec![1u8; 638]);
        // Sec 2
        rep.extend_from_slice(&2_u32.to_le_bytes());
        rep.extend_from_slice(&1984_u32.to_le_bytes());
        rep.extend_from_slice(&496_u32.to_le_bytes());
        rep.extend_from_slice(&vec![2u8; 1984]);
        // Sec 3..10
        for section in 3_u32..=10 {
            rep.extend_from_slice(&section.to_le_bytes());
            rep.extend_from_slice(&0_u32.to_le_bytes());
            rep.extend_from_slice(&0_u32.to_le_bytes());
        }
        // Sec 11
        rep.extend_from_slice(&11_u32.to_le_bytes());
        rep.extend_from_slice(&0_u32.to_le_bytes());
        rep.extend_from_slice(&4_u32.to_le_bytes());
        for subtype in [4_u32, 2, 3, 1] {
            rep.extend_from_slice(&subtype.to_le_bytes());
            rep.extend_from_slice(&0_u32.to_le_bytes());
        }
        rep.extend_from_slice(&[0_u8; TRAILER_SIZE]);
        write_valid_checksum_for_tests(&mut rep);

        assert!(!is_rep_plus_save(&rep));
        let rep_plus = convert_rep_to_rep_plus(&rep).expect("convert to rep+");
        assert!(is_rep_plus_save(&rep_plus));
        let back_to_rep = convert_rep_plus_to_rep(&rep_plus).expect("convert back to rep");
        assert!(!is_rep_plus_save(&back_to_rep));
        assert_eq!(rep, back_to_rep);
    }

    #[test]
    fn test_repplus_extra_preservation_and_safeguards() {
        let mut rep_plus = REPENTANCE_MAGIC.to_vec();
        rep_plus.extend_from_slice(&0x1234_5678_u32.to_le_bytes());
        // Sec 1 (642 entries)
        rep_plus.extend_from_slice(&1_u32.to_le_bytes());
        rep_plus.extend_from_slice(&642_u32.to_le_bytes());
        rep_plus.extend_from_slice(&642_u32.to_le_bytes());
        let mut sec1_data = vec![0u8; 642];
        sec1_data[1] = 1; // Mom defeated
        sec1_data[638] = 1; // Play Online
        sec1_data[639] = 0; // Win Online (locked)
        sec1_data[640] = 1; // Win Online Daily
        sec1_data[641] = 1; // Read Up! (item descriptions)
        rep_plus.extend_from_slice(&sec1_data);

        // Sec 2 (523 counters = 2092 bytes)
        rep_plus.extend_from_slice(&2_u32.to_le_bytes());
        rep_plus.extend_from_slice(&2092_u32.to_le_bytes());
        rep_plus.extend_from_slice(&523_u32.to_le_bytes());
        let mut sec2_data = vec![0u8; 2092];
        // Set counter 496 (the first Rep+ counter) to 42
        sec2_data[496 * 4..496 * 4 + 4].copy_from_slice(&42u32.to_le_bytes());
        rep_plus.extend_from_slice(&sec2_data);

        // Sec 3..10
        for section in 3_u32..=10 {
            rep_plus.extend_from_slice(&section.to_le_bytes());
            rep_plus.extend_from_slice(&0_u32.to_le_bytes());
            rep_plus.extend_from_slice(&0_u32.to_le_bytes());
        }
        // Sec 11
        rep_plus.extend_from_slice(&11_u32.to_le_bytes());
        rep_plus.extend_from_slice(&0_u32.to_le_bytes());
        rep_plus.extend_from_slice(&4_u32.to_le_bytes());
        for subtype in [4_u32, 2, 3, 1] {
            rep_plus.extend_from_slice(&subtype.to_le_bytes());
            rep_plus.extend_from_slice(&0_u32.to_le_bytes());
        }
        rep_plus.extend_from_slice(&[0_u8; TRAILER_SIZE]);
        write_valid_checksum_for_tests(&mut rep_plus);

        assert!(is_rep_plus_save(&rep_plus));

        // 1. Extract extra from Rep+
        let extra = extract_rep_plus_extra(&rep_plus).expect("extracted extra");
        assert_eq!(extra.extra_achievements, vec![1, 0, 1, 1]);
        let counter_496 = u32::from_le_bytes(extra.extra_counters[0..4].try_into().unwrap());
        assert_eq!(counter_496, 42);

        // 2. Convert to Rep (simulating iOS download)
        let rep = convert_rep_plus_to_rep(&rep_plus).expect("convert to rep");
        assert!(!is_rep_plus_save(&rep));

        // 3. Convert back to Rep+ with preserved extra
        let restored = convert_rep_to_rep_plus_with_extra(&rep, &extra, &[]).expect("restore rep+");
        assert!(is_rep_plus_save(&restored));
        assert_eq!(restored, rep_plus);

        // 4. Test Mom defeat safeguard: even with empty extra and empty steam IDs,
        // achievement 641 ("Read Up!") is set to 1 because Mom was defeated (sec1_data[1] == 1)
        let blank_extra = RepPlusExtra::default();
        let safe_rep_plus = convert_rep_to_rep_plus_with_extra(&rep, &blank_extra, &[]).expect("safe rep+");
        assert_eq!(safe_rep_plus[670 + 3], 1); // 670 + 3 is achievement 641

        // 5. Test Steam unlocked overlay: unlock 639 ("Win Online") via Steam cache
        let steam_restored = convert_rep_to_rep_plus_with_extra(&rep, &extra, &[639]).expect("steam overlay");
        assert_eq!(steam_restored[670 + 1], 1); // achievement 639 now unlocked

        // 6. Test healing an existing Rep+ save where achievement 641 was mistakenly 0
        let mut corrupted_rep_plus = rep_plus.clone();
        corrupted_rep_plus[670 + 3] = 0; // achievement 641 wiped
        write_valid_checksum_for_tests(&mut corrupted_rep_plus);
        let healed = convert_rep_to_rep_plus_with_extra(&corrupted_rep_plus, &blank_extra, &[]).expect("healed");
        assert_eq!(healed[670 + 3], 1); // healed back to 1!
    }

    #[test]
    fn roundtrip_rep_plus_10r_preserves_sec10_sec12_and_header_tag() {
        let mut rep_plus_10r = REPENTANCE_MAGIC_10.to_vec();
        rep_plus_10r.extend_from_slice(&0xe804_9222_u32.to_le_bytes());

        // Sec 1 (642 entries)
        let mut sec1_data = vec![0_u8; 642];
        sec1_data[1] = 1;
        sec1_data[638] = 1;
        sec1_data[641] = 1;
        write_section(&mut rep_plus_10r, 1, 642, 642, &sec1_data);

        // Sec 2 (523 counters)
        let mut sec2_data = vec![0_u8; 2092];
        sec2_data[496 * 4..496 * 4 + 4].copy_from_slice(&99_u32.to_le_bytes());
        write_section(&mut rep_plus_10r, 2, 2092, 523, &sec2_data);

        // Sec 3..9
        for section in 3_u32..=9 {
            write_section(&mut rep_plus_10r, section, 0, 0, &[]);
        }

        // Sec 10 (81 entries in 10R)
        let mut sec10_data = vec![0_u8; 81];
        sec10_data[80] = 1;
        write_section(&mut rep_plus_10r, 10, 81 * 4, 81, &sec10_data);

        // Sec 11
        let mut sec11_payload = Vec::new();
        for subtype in [4_u32, 2, 3, 1] {
            sec11_payload.extend_from_slice(&subtype.to_le_bytes());
            sec11_payload.extend_from_slice(&0_u32.to_le_bytes());
        }
        write_section(&mut rep_plus_10r, 11, 0, 4, &sec11_payload);

        // Sec 12 (37 entries in 10R)
        let mut sec12_data = vec![0_u8; 37];
        sec12_data[1] = 1;
        sec12_data[26] = 1;
        write_section(&mut rep_plus_10r, 12, 37, 37, &sec12_data);

        rep_plus_10r.extend_from_slice(&0x0000_83d3_u32.to_le_bytes());
        rep_plus_10r.extend_from_slice(&0_u32.to_le_bytes());
        write_valid_checksum_for_tests(&mut rep_plus_10r);

        assert!(is_rep_plus_save(&rep_plus_10r));
        assert_eq!(
            canonicalize_save(&rep_plus_10r).unwrap().encoding,
            SaveEncoding::SteamCanonical
        );

        let extra = extract_rep_plus_extra(&rep_plus_10r).expect("extract 10R extra");
        assert!(extra.is_rep_plus_10r);
        assert_eq!(extra.header_tag_10r, Some([0x22, 0x92, 0x04, 0xe8]));
        assert_eq!(extra.sec10_extra, vec![1]);
        assert_eq!(extra.sec12_data, sec12_data);

        // Convert PC 10R -> iOS 09R
        let mut ios_rep = convert_rep_plus_to_rep(&rep_plus_10r).expect("convert 10R to 09R");
        assert!(ios_rep.starts_with(REPENTANCE_MAGIC));
        assert_eq!(&ios_rep[16..20], &[0, 0, 0, 0]);
        assert!(!is_rep_plus_save(&ios_rep));
        let ios_parsed = parse_canonical(&ios_rep).unwrap();
        assert_eq!(ios_parsed.sections.len(), 11);
        assert_eq!(ios_parsed.sections[9].count, 80);

        // Simulate iOS LZ4 encoding + unlocking achievement 100 on iOS
        ios_rep[32 + 100] = 1;
        write_valid_checksum_for_tests(&mut ios_rep);
        let ios_lz4 = literal_only_lz4(&ios_rep);

        // Convert iOS 09R (LZ4) -> PC 10R with preserved extra
        let restored = convert_rep_to_rep_plus_with_extra(&ios_lz4, &extra, &[])
            .expect("restore 10R from iOS");
        assert!(restored.starts_with(REPENTANCE_MAGIC_10));
        assert_eq!(restored[32 + 100], 1);
        assert_eq!(restored[32 + 638], 1);
        assert_eq!(restored[32 + 641], 1);

        // Verify exact match with original 10R save once achievement 100 is aligned
        let mut expected = rep_plus_10r.clone();
        expected[32 + 100] = 1;
        write_valid_checksum_for_tests(&mut expected);
        assert_eq!(restored, expected);
    }

    #[test]
    fn normalizes_rep_plus_progression_marks_for_ios_and_restores_roundtrip() {
        let mut rep_plus_10r = REPENTANCE_MAGIC_10.to_vec();
        rep_plus_10r.extend_from_slice(&0xe804_9222_u32.to_le_bytes());

        let mut sec1_data = vec![0_u8; 642];
        sec1_data[1] = 1;
        sec1_data[641] = 1;
        write_section(&mut rep_plus_10r, 1, 642, 642, &sec1_data);

        let mut sec2_data = vec![0_u8; 2092];
        // Delirium marks with Rep+ bitmasks: Isaac (173) = 3, Lost (183) = 3, Bethany (404) = 3
        sec2_data[173 * 4..173 * 4 + 4].copy_from_slice(&3_u32.to_le_bytes());
        sec2_data[183 * 4..183 * 4 + 4].copy_from_slice(&3_u32.to_le_bytes());
        sec2_data[404 * 4..404 * 4 + 4].copy_from_slice(&3_u32.to_le_bytes());
        // Online bits on T Azazel: Satan (261) = 7 (4|2|1), Lamb (318) = 5 (4|1)
        sec2_data[261 * 4..261 * 4 + 4].copy_from_slice(&7_u32.to_le_bytes());
        sec2_data[318 * 4..318 * 4 + 4].copy_from_slice(&5_u32.to_le_bytes());
        // Non-progression stats (Delirium kills 187 = 8, Best Streak 23 = 3, Greed coins 159 = 5)
        sec2_data[23 * 4..23 * 4 + 4].copy_from_slice(&3_u32.to_le_bytes());
        sec2_data[159 * 4..159 * 4 + 4].copy_from_slice(&5_u32.to_le_bytes());
        sec2_data[187 * 4..187 * 4 + 4].copy_from_slice(&8_u32.to_le_bytes());
        write_section(&mut rep_plus_10r, 2, 2092, 523, &sec2_data);

        for section in 3_u32..=9 {
            write_section(&mut rep_plus_10r, section, 0, 0, &[]);
        }
        write_section(&mut rep_plus_10r, 10, 81 * 4, 81, &[0_u8; 81]);
        let mut sec11_payload = Vec::new();
        for subtype in [4_u32, 2, 3, 1] {
            sec11_payload.extend_from_slice(&subtype.to_le_bytes());
            sec11_payload.extend_from_slice(&0_u32.to_le_bytes());
        }
        write_section(&mut rep_plus_10r, 11, 0, 4, &sec11_payload);
        write_section(&mut rep_plus_10r, 12, 37, 37, &[0_u8; 37]);
        rep_plus_10r.extend_from_slice(&[0_u8; TRAILER_SIZE]);
        write_valid_checksum_for_tests(&mut rep_plus_10r);

        let extra = extract_rep_plus_extra(&rep_plus_10r).expect("extract extra");
        assert_eq!(extra.progression_marks.get(&173), Some(&3));
        assert_eq!(extra.progression_marks.get(&183), Some(&3));
        assert_eq!(extra.progression_marks.get(&404), Some(&3));
        assert_eq!(extra.progression_marks.get(&261), Some(&7));
        assert_eq!(extra.progression_marks.get(&318), Some(&5));
        assert!(!extra.progression_marks.contains_key(&23));
        assert!(!extra.progression_marks.contains_key(&159));
        assert!(!extra.progression_marks.contains_key(&187));

        let ios_rep = convert_rep_plus_to_rep(&rep_plus_10r).expect("convert to ios 09r");
        let parsed = parse_canonical(&ios_rep).unwrap();
        let ios_sec2 = parsed.sections[1].payload;
        let read_u32_at = |idx: usize| -> u32 {
            u32::from_le_bytes(ios_sec2[idx * 4..idx * 4 + 4].try_into().unwrap())
        };
        // Normalized marks for iOS rendering
        assert_eq!(read_u32_at(173), 2);
        assert_eq!(read_u32_at(183), 2);
        assert_eq!(read_u32_at(404), 2);
        assert_eq!(read_u32_at(261), 2);
        assert_eq!(read_u32_at(318), 1);
        // Non-progression counters untouched
        assert_eq!(read_u32_at(23), 3);
        assert_eq!(read_u32_at(159), 5);
        assert_eq!(read_u32_at(187), 8);

        // Lossless restoration back to 10R
        let restored = convert_rep_to_rep_plus_with_extra(&ios_rep, &extra, &[]).unwrap();
        assert_eq!(restored, rep_plus_10r);
    }
}
