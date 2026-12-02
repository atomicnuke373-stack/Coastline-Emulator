//! Opt-in attribution of null or substitute SRVs at a shader table bind.
//! Binding metadata identifies the declared slot. It cannot establish
//! whether a GPU lane executed the instruction that reads that slot.

use std::sync::{Mutex, OnceLock};

use super::{TableGroup, view_kind};
use crate::descriptor::{self, View, host::{FixedSrvBacking, HostHeap}};
use crate::{host::HostList, pipeline::Shader};
use victory_shader::{ResourceType, UsedResource};

pub(super) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TRACE_FIXED_SRVS").is_some_and(|v| v == "1"))
        && tracing::enabled!(tracing::Level::WARN)
}

fn fixed_texture_srv(group: &TableGroup, used: &UsedResource) -> bool {
    used.kind == ResourceType::Srv
        && used.dwords == 8
        && used.table_offset_dwords.is_multiple_of(8)
        && group.indexed.is_empty()
}

#[derive(Clone, Copy)]
pub(super) struct Trace<'a> {
    shader: &'a Shader,
    used: UsedResource,
}

impl<'a> Trace<'a> {
    pub(super) fn for_entry(shader: Option<&'a Shader>, group: &TableGroup, used: &UsedResource) -> Option<Self> {
        let shader = shader?;
        fixed_texture_srv(group, used).then_some(Self { shader, used: *used })
    }

    pub(super) fn entry(
        self,
        list: &'a HostList,
        host: &'a HostHeap,
        index: u32,
        title_index: u32,
        handle: u64,
        copied: bool,
    ) -> Entry<'a> {
        self.entry_for_record(list, host, index, title_index, handle, copied, descriptor::record_at(handle))
    }

    pub(super) fn entry_for_record(
        self,
        list: &'a HostList,
        host: &'a HostHeap,
        index: u32,
        title_index: u32,
        handle: u64,
        copied: bool,
        record: Option<[u32; 3]>,
    ) -> Entry<'a> {
        Entry { trace: self, list, host, index, title_index, handle, copied, record }
    }
}

pub(super) struct Entry<'a> {
    trace: Trace<'a>,
    list: &'a HostList,
    host: &'a HostHeap,
    index: u32,
    title_index: u32,
    handle: u64,
    copied: bool,
    record: Option<[u32; 3]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reason {
    NullObject,
    ZeroPlacement,
    NeutralPlaceholder,
    PreviousHostRecord,
    NoTitleRecord,
    ExpiredTitleRecord,
    DifferentViewKind,
    RequestedRecordUnpublished,
    RequestedRecordMadeNull,
}

fn placed_address(desc: &[u32; 16]) -> u64 {
    u64::from(desc[10]) | u64::from(desc[11]) << 32
}

fn classify(record: Option<[u32; 3]>, view: Option<&View>, backing: FixedSrvBacking) -> Option<Reason> {
    match (record, view) {
        (None, None) => return Some(Reason::NoTitleRecord),
        (None, Some(_)) => return None,
        (Some(_), None) => return Some(Reason::ExpiredTitleRecord),
        (_, Some(View::Shader(0, _))) => return Some(Reason::NullObject),
        (_, Some(View::Placed(false, _, desc))) if placed_address(desc) == 0 => return Some(Reason::ZeroPlacement),
        (_, Some(view)) if view_kind(view) != Some(ResourceType::Srv) => return Some(Reason::DifferentViewKind),
        _ => {}
    }
    match backing {
        FixedSrvBacking::Current => None,
        FixedSrvBacking::Neutral => Some(Reason::NeutralPlaceholder),
        FixedSrvBacking::Previous => Some(Reason::PreviousHostRecord),
        FixedSrvBacking::Unpublished => Some(Reason::RequestedRecordUnpublished),
        FixedSrvBacking::Null => Some(Reason::RequestedRecordMadeNull),
    }
}

#[derive(Default)]
struct Identity<'a> {
    object: Option<usize>,
    placement: Option<u64>,
    resource_desc: Option<&'a [u32; 14]>,
    view_desc: Option<&'a [u32]>,
}

impl<'a> Identity<'a> {
    fn of(view: Option<&'a View>) -> Self {
        match view {
            Some(View::Shader(object, desc)) => Self {
                object: Some(*object),
                view_desc: desc.as_ref().map(|d| d.as_slice()),
                ..Self::default()
            },
            Some(View::Placed(false, resource, desc)) => Self {
                placement: Some(placed_address(desc)),
                resource_desc: Some(resource),
                view_desc: Some(&desc[..10]),
                ..Self::default()
            },
            _ => Self::default(),
        }
    }

    fn mips(&self) -> Option<(u32, u32)> {
        let d = self.view_desc?;
        matches!(d[1], 2..=5 | 8..=10).then_some((d[4], d[5]))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Seen {
    heap: u64,
    handle: u64,
    record: Option<[u32; 3]>,
    reason: Reason,
}

fn first(seen: Seen) -> bool {
    // Leave a separate budget for requested resources even if the opening
    // uses many intentionally null, unwritten, or retired table entries.
    static REPORTED: [Mutex<Vec<Seen>>; 3] = [const { Mutex::new(Vec::new()) }; 3];
    let (bin, cap) = match seen.reason {
        Reason::NullObject | Reason::ZeroPlacement | Reason::NeutralPlaceholder | Reason::PreviousHostRecord => (0, 24),
        Reason::NoTitleRecord | Reason::ExpiredTitleRecord => (1, 24),
        _ => (2, 96),
    };
    let mut reported = REPORTED[bin].lock().unwrap_or_else(|e| e.into_inner());
    if reported.len() >= cap || reported.contains(&seen) {
        return false;
    }
    reported.push(seen);
    true
}

impl Entry<'_> {
    pub(super) fn observe(self, view: Option<&View>) {
        let Some(slot) = self.host.fixed_srv_slot(self.index, self.handle, self.record, self.copied) else {
            return;
        };
        let Some(reason) = classify(self.record, view, slot.backing) else {
            return;
        };
        let heap = self.host.id();
        if !first(Seen { heap, handle: self.handle, record: self.record, reason }) {
            return;
        }
        let identity = Identity::of(view);
        tracing::warn!(
            ?reason,
            backing = ?slot.backing,
            stage = self.trace.shader.stage,
            shader = self.trace.shader.hash.as_str(),
            frame = crate::frame::current(),
            list_epoch = self.list.epoch(),
            root_slot = self.trace.used.slot,
            table_dword = self.trace.used.table_offset_dwords,
            register = self.trace.used.lower_bound,
            heap,
            title_slot = self.title_index,
            host_slot = self.index,
            handle = format_args!("{:#x}", self.handle),
            copied = self.copied,
            record = ?self.record,
            shown = format_args!("{:#x}", slot.shown),
            object = ?identity.object,
            placement = ?identity.placement.map(|a| format!("{a:#x}")),
            resource_format = ?identity.resource_desc.map(|d| d[8]),
            resource_desc = ?identity.resource_desc,
            view_format = ?identity.view_desc.map(|d| d[0]),
            view_dimension = ?identity.view_desc.map(|d| d[1]),
            requested_mips = ?identity.mips(),
            view_desc = ?identity.view_desc,
            "fixed SRV table bind observed a null or substitute",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_shader::{RootType, resource::RootIndexedView};

    #[test]
    fn fixed_srv_trace_distinguishes_declared_nulls_and_host_failures() {
        let record = Some([0, 7, 4]);
        let mut desc = [0; 16];
        desc[..6].copy_from_slice(&[98, 5, 0, 0, 3, 4]);
        let mut resource = [0; 14];
        resource[0] = 3;
        resource[8] = 97;

        assert_eq!(classify(record, Some(&View::Shader(0, None)), FixedSrvBacking::Null), Some(Reason::NullObject));
        let unbound = View::Placed(false, resource, desc);
        assert_eq!(classify(record, Some(&unbound), FixedSrvBacking::Null), Some(Reason::ZeroPlacement));
        desc[10..12].copy_from_slice(&[0x8765_4321, 1]);
        let placed = View::Placed(false, resource, desc);
        let identity = Identity::of(Some(&placed));
        assert_eq!(identity.placement, Some(0x1_8765_4321));
        assert_eq!(identity.mips(), Some((3, 4)));
        assert_eq!(identity.view_desc.map(|d| d[0]), Some(98));
        assert_eq!(identity.resource_desc.map(|d| d[8]), Some(97));

        for (backing, expected) in [
            (FixedSrvBacking::Current, None),
            (FixedSrvBacking::Neutral, Some(Reason::NeutralPlaceholder)),
            (FixedSrvBacking::Previous, Some(Reason::PreviousHostRecord)),
            (FixedSrvBacking::Unpublished, Some(Reason::RequestedRecordUnpublished)),
            (FixedSrvBacking::Null, Some(Reason::RequestedRecordMadeNull)),
        ] {
            assert_eq!(classify(record, Some(&placed), backing), expected);
        }
        assert_eq!(classify(None, None, FixedSrvBacking::Null), Some(Reason::NoTitleRecord));
        assert_eq!(classify(record, None, FixedSrvBacking::Null), Some(Reason::ExpiredTitleRecord));
        assert_eq!(classify(record, Some(&View::Constant(32, 16)), FixedSrvBacking::Current), Some(Reason::DifferentViewKind));
        assert_eq!(classify(None, Some(&placed), FixedSrvBacking::Null), None);
    }

    #[test]
    fn fixed_srv_trace_excludes_dynamic_indices_and_buffer_declarations() {
        let declaration = UsedResource {
            kind: ResourceType::Srv, root: RootType::Table, table_offset_dwords: 8,
            lower_bound: 1, stride: 0, dwords: 8, user_data: 0, slot: 4,
        };
        let plan = super::super::TablePlan::new(&[declaration], &[]);
        assert!(fixed_texture_srv(&plan.groups[0], &declaration));
        assert!(!fixed_texture_srv(&plan.groups[0], &UsedResource { dwords: 4, ..declaration }));
        assert!(!fixed_texture_srv(&plan.groups[0], &UsedResource { table_offset_dwords: 9, ..declaration }));
        let indexed = RootIndexedView { table_slot: 4, constant_slot: 0, constant_dword: 0, byte_offset: 32, shift: 5 };
        let plan = super::super::TablePlan::new(&[declaration], &[indexed]);
        assert!(!fixed_texture_srv(&plan.groups[0], &declaration));
    }
}
