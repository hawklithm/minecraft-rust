//! Native statistic deltas and the three statistics-screen lists (26.3).
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};
use serde::Deserialize;

#[derive(Deserialize)]
struct Custom { id: u32, name: String, formatter: String }
#[derive(Deserialize)]
struct Item { id: u32, description: String, block: u32, block_item: bool }
#[derive(Deserialize)]
struct Entity { id: u32, description: String }
#[derive(Deserialize)]
struct Facts {
    protocol: u32, custom_stats: Vec<Custom>, items: Vec<Item>,
    entities: Vec<Entity>, block_items: Vec<u32>,
}
fn facts() -> &'static Facts {
    static DATA: OnceLock<Facts> = OnceLock::new();
    DATA.get_or_init(|| {
        let data: Facts = serde_json::from_str(include_str!("../data/statistics_26_3.json"))
            .expect("generated native statistics registry");
        assert_eq!(data.protocol, 777);
        assert!(data.items.iter().enumerate().all(|(id, row)| row.id == id as u32));
        assert!(data.entities.iter().enumerate().all(|(id, row)| row.id == id as u32));
        assert!(data.custom_stats.iter().enumerate().all(|(id, row)| row.id == id as u32));
        data
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatisticsCounter {
    values: Arc<BTreeMap<(u32, u32), i32>>,
    pub revision: u64,
}
impl StatisticsCounter {
    pub fn value(&self, kind: u32, value: u32) -> i32 {
        self.values.get(&(kind, value)).copied().unwrap_or(0)
    }
    /// Decode before mutating: a malformed final entry cannot apply half a map.
    /// Native map values are signed VarInts; duplicate keys retain the last value.
    pub fn apply_packet(&mut self, payload: &[u8]) -> bool {
        let mut c = component_core::Cursor::new(payload, 0);
        let Ok(count) = c.varint() else { return false };
        if count as usize > c.remaining() / 3 { return false; }
        let mut delta = BTreeMap::new();
        let data = facts();
        for _ in 0..count {
            let (Ok(kind), Ok(id), Ok(value)) = (c.varint(), c.varint(), c.varint()) else { return false };
            let limit = match kind {
                0 => data.block_items.len(), 1..=5 => data.items.len(),
                6..=7 => data.entities.len(), 8 => data.custom_stats.len(), _ => return false,
            };
            if id as usize >= limit { return false; }
            delta.insert((kind, id), value as i32);
        }
        if c.remaining() != 0 { return false; }
        Arc::make_mut(&mut self.values).extend(delta);
        self.revision = self.revision.wrapping_add(1);
        true
    }
}

/// `StatFormatter.DEFAULT`, with the fixed US integer grouping.
pub fn format_integer(value: i32) -> String {
    let digits = (value as i64).abs().to_string();
    let mut out = String::new();
    if value < 0 { out.push('-'); }
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 { out.push(','); }
        out.push(ch);
    }
    out
}

pub fn format_stat(formatter: &str, value: i32) -> String {
    let n = value as f64;
    match formatter {
        "divide_by_ten" => format!("{:.2}", n * 0.1),
        "distance" if n / 100000.0 > 0.5 => format!("{:.2} km", n / 100000.0),
        "distance" if n / 100.0 > 0.5 => format!("{:.2} m", n / 100.0),
        "distance" => format!("{value} cm"),
        "time" => {
            let seconds = n / 20.0;
            let minutes = seconds / 60.0;
            let hours = minutes / 60.0;
            let days = hours / 24.0;
            let years = days / 365.0;
            if years > 0.5 { format!("{years:.2} y") }
            else if days > 0.5 { format!("{days:.2} d") }
            else if hours > 0.5 { format!("{hours:.2} h") }
            else if minutes > 0.5 { format!("{minutes:.2} min") }
            else {
                // Double.toString retains .0 for whole seconds and switches
                // to scientific notation for large negative saved counters.
                let text = if seconds.abs() >= 1e7 {
                    let s = format!("{seconds:E}");
                    let (mantissa, exponent) = s.split_once('E').unwrap();
                    format!("{}{}E{}", mantissa, if mantissa.contains('.') { "" } else { ".0" }, exponent)
                } else {
                    let s = seconds.to_string();
                    if s.contains('.') { s } else { s + ".0" }
                };
                text + " s"
            }
        }
        _ => format_integer(value),
    }
}

pub fn translated(key: &str) -> String { crate::lang::translate(key).unwrap_or(key).to_owned() }
pub const ITEM_COLUMNS: [u32; 6] = [0, 3, 1, 2, 4, 5];
pub const ITEM_COLUMN_KEYS: [&str; 6] = ["stat_type.minecraft.mined", "stat_type.minecraft.broken",
    "stat_type.minecraft.crafted", "stat_type.minecraft.used", "stat_type.minecraft.picked_up", "stat_type.minecraft.dropped"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatisticRow {
    pub label: String,
    pub values: Vec<String>,
    pub item: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatisticsView {
    pub counter: StatisticsCounter,
    pub available: bool,
    pub loading: bool,
    pub tab: usize,
    pub scroll: usize,
    pub sort_column: Option<usize>,
    pub sort_order: i8,
    waiting_revision: u64,
    item_rows: Vec<u32>,
    mob_rows: Vec<u32>,
}
impl StatisticsView {
    pub fn open(&mut self, counter: StatisticsCounter, available: bool) {
        *self = Self { waiting_revision: counter.revision, counter, available,
            loading: available, ..Self::default() };
    }
    pub fn observe(&mut self, counter: StatisticsCounter, available: bool) {
        self.counter = counter;
        if !available { self.available = false; self.loading = false; return; }
        if !self.available { return; }
        if self.loading && self.counter.revision != self.waiting_revision {
            self.loading = false;
            let data = facts();
            let mut items = BTreeSet::new();
            for (&(kind, id), &count) in self.counter.values.iter() {
                if count <= 0 { continue; }
                if (1..=5).contains(&kind) { items.insert(id); }
                else if kind == 0 { if let Some(item) = data.block_items.get(id as usize) { items.insert(*item); } }
            }
            items.remove(&0); // Native excludes AIR after adding mined block items.
            self.item_rows = items.into_iter().collect();
            self.mob_rows = data.entities.iter().filter(|entity|
                self.counter.value(6, entity.id) > 0 || self.counter.value(7, entity.id) > 0)
                .map(|entity| entity.id).collect();
        }
    }
    pub fn select_tab(&mut self, tab: usize) { self.tab = tab.min(2); self.scroll = 0; }
    fn item_value(&self, item: u32, column: usize) -> Option<i32> {
        let row = facts().items.get(item as usize)?;
        if column == 0 {
            row.block_item.then(|| self.counter.value(0, row.block))
        } else { Some(self.counter.value(*ITEM_COLUMNS.get(column)?, item)) }
    }
    pub fn sort_by_column(&mut self, column: usize) {
        if column >= 6 { return; }
        if self.sort_column != Some(column) { self.sort_column = Some(column); self.sort_order = -1; }
        else if self.sort_order == -1 { self.sort_order = 1; }
        else { self.sort_column = None; self.sort_order = 0; }
        // Native's third click compares equal and keeps the current row order.
        if self.sort_order != 0 {
            let mut rows = std::mem::take(&mut self.item_rows);
            rows.sort_by(|a, b| {
                let order = self.item_value(*a, column).unwrap_or(-1)
                    .cmp(&self.item_value(*b, column).unwrap_or(-1)).then_with(|| a.cmp(b));
                if self.sort_order < 0 { order.reverse() } else { order }
            });
            self.item_rows = rows;
        }
    }
    pub fn rows(&self) -> Vec<StatisticRow> {
        if self.loading || !self.available { return Vec::new(); }
        let data = facts();
        match self.tab {
            1 => self.item_rows.iter().filter_map(|id| {
                let item = data.items.get(*id as usize)?;
                Some(StatisticRow { label: translated(&item.description), item: Some(*id),
                    values: (0..6).map(|col| self.item_value(*id, col).map(format_integer).unwrap_or_else(|| "-".into())).collect() })
            }).collect(),
            2 => {
                let mut rows: Vec<_> = self.mob_rows.iter().filter_map(|id| {
                    let mob = data.entities.get(*id as usize)?;
                    Some(StatisticRow { label: translated(&mob.description), item: None,
                        values: vec![format_integer(self.counter.value(6, *id)), format_integer(self.counter.value(7, *id))] })
                }).collect();
                rows.sort_by(|a, b| a.label.cmp(&b.label));
                rows
            }
            _ => {
                let mut rows: Vec<_> = data.custom_stats.iter().map(|stat| {
                    let key = format!("stat.{}", stat.name.replace(':', "."));
                    StatisticRow { label: translated(&key), item: None,
                        values: vec![format_stat(&stat.formatter, self.counter.value(8, stat.id))] }
                }).collect();
                rows.sort_by(|a, b| a.label.cmp(&b.label));
                rows
            }
        }
    }
    pub fn scroll_by(&mut self, delta: i32, visible: usize) {
        self.scroll = (self.scroll as i64 + delta as i64).clamp(0,
            self.rows().len().saturating_sub(visible) as i64) as usize;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn packet(values: &[(u32, u32, i32)]) -> Vec<u8> {
        let mut b = Vec::new(); component_core::varint(&mut b, values.len() as u32);
        for &(kind, id, count) in values { for v in [kind, id, count as u32] { component_core::varint(&mut b, v); } }
        b
    }
    #[test]
    fn native_formatters_match_exported_values() {
        let native: serde_json::Value = serde_json::from_str(include_str!("../../rust_server/tests/fixtures/player_stats_26_3.json")).unwrap();
        for row in native["formatters"].as_array().unwrap() {
            assert_eq!(format_stat(row["formatter"].as_str().unwrap(), row["value"].as_i64().unwrap() as i32), row["text"].as_str().unwrap());
        }
    }
    #[test]
    fn checked_deltas_are_atomic_and_empty_reply_finishes_loading() {
        let mut counter = StatisticsCounter::default();
        assert!(counter.apply_packet(&packet(&[(2, 1007, 3), (2, 1007, 7)])));
        let baseline = counter.clone();
        let mut malformed = packet(&[(2, 1007, 9), (2, 1067, 1)]); malformed.pop();
        assert!(!counter.apply_packet(&malformed)); assert_eq!(counter, baseline);
        assert!(!counter.apply_packet(&packet(&[(9, 0, 1)])));
        let mut view = StatisticsView::default(); view.open(counter.clone(), true);
        assert!(view.loading);
        assert!(counter.apply_packet(&[0])); view.observe(counter.clone(), true);
        assert!(!view.loading); assert_eq!(counter.value(2, 1007), 7);
        assert_eq!(view.rows().len(), facts().custom_stats.len());
    }
    #[test]
    fn item_rows_and_sort_cycle_retain_absent_deltas_and_native_tie_order() {
        let mut counter = StatisticsCounter::default();
        let mut view = StatisticsView::default(); view.open(counter.clone(), true);
        assert!(counter.apply_packet(&packet(&[(2, 1007, 3), (2, 1067, 9)])));
        view.observe(counter.clone(), true); view.select_tab(1);
        view.sort_by_column(3); assert_eq!(view.rows()[0].item, Some(1067));
        view.sort_by_column(3); assert_eq!(view.rows()[0].item, Some(1007));
        view.sort_by_column(3); assert_eq!(view.sort_column, None); assert_eq!(view.rows()[0].item, Some(1007));
        assert!(counter.apply_packet(&packet(&[(2, 1007, 11)]))); view.observe(counter, true);
        assert_eq!(view.rows()[1].values[3], "9");
        view.observe(StatisticsCounter::default(), false); assert!(view.rows().is_empty());
    }
}
