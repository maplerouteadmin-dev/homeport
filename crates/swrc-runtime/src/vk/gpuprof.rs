//! GPU time per render pass (SWRC_GPUPROF=1): a timestamp before each pass,
//! after it, and at the end of each submission; when the submission
//! completes, the time between marks goes to the label of the earlier mark
//! (a pass: its size, formats and draw count; "between": copies, barriers
//! and dispatches outside passes). Every 300 submissions the labels that took
//! the most GPU time are logged. For finding what a slow GPU (a Steam Deck)
//! spends its frames on.

use ash::vk;
use std::collections::HashMap;

/// Marks per submission (passes x 2 + 1); more are not timed.
const MAX_MARKS: u32 = 4096;
const REPORT_EVERY: u64 = 300;

pub struct GpuProf {
    pools: Vec<vk::QueryPool>,
    /// Per slot: the label of each mark written so far.
    labels: Vec<Vec<String>>,
    /// Nanoseconds per timestamp tick.
    period: f64,
    /// Label -> (nanoseconds, count) since the last report.
    totals: HashMap<String, (f64, u64)>,
    submissions: u64,
    /// Frames presented at the last report.
    last_frames: u64,
    /// Per slot: its submission's timeline value (SWRC_SUBTRACE).
    pub values: Vec<u64>,
}

impl GpuProf {
    /// A profiler with one query pool per submission slot, if SWRC_GPUPROF
    /// is set and the queue has timestamps.
    pub fn new(d: &ash::Device, slots: usize, period: f32) -> Option<GpuProf> {
        if !crate::env_flag!("SWRC_GPUPROF") || period <= 0.0 {
            return None;
        }
        let info = vk::QueryPoolCreateInfo::default().query_type(vk::QueryType::TIMESTAMP).query_count(MAX_MARKS);
        let pools = (0..slots)
            .map(|_| unsafe { d.create_query_pool(&info, None) })
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        eprintln!("[gpuprof] timing render passes on the GPU ({period} ns a tick)");
        Some(GpuProf {
            pools,
            labels: vec![Vec::new(); slots],
            period: period as f64,
            totals: HashMap::new(),
            submissions: 0,
            last_frames: crate::nvn::presents(),
            values: vec![0; slots],
        })
    }

    /// A new command buffer in `slot`: its queries are reset.
    pub fn begin(&mut self, d: &ash::Device, cb: vk::CommandBuffer, slot: usize) {
        unsafe { d.cmd_reset_query_pool(cb, self.pools[slot], 0, MAX_MARKS) };
        self.labels[slot].clear();
        // A first mark: a submission without passes (compute only) is timed too.
        self.mark(d, cb, slot, "submission start".into());
    }

    /// A timestamp labelled `label` (outside render passes).
    pub fn mark(&mut self, d: &ash::Device, cb: vk::CommandBuffer, slot: usize, label: String) {
        let n = self.labels[slot].len() as u32;
        if n >= MAX_MARKS {
            return;
        }
        unsafe { d.cmd_write_timestamp2(cb, vk::PipelineStageFlags2::ALL_COMMANDS, self.pools[slot], n) };
        self.labels[slot].push(label);
    }

    /// Renames the latest mark of `slot` (a pass's draw count is known at
    /// its end).
    pub fn relabel_last_pass(&mut self, slot: usize, label: String) {
        if let Some(l) = self.labels[slot].iter_mut().rev().find(|l| l.starts_with("pass ")) {
            *l = label;
        }
    }

    /// `slot`'s submission completed: adds its times, and reports now and
    /// then.
    pub fn collect(&mut self, d: &ash::Device, slot: usize) {
        let labels = std::mem::take(&mut self.labels[slot]);
        if labels.len() < 2 {
            return;
        }
        let mut ticks = vec![0u64; labels.len()];
        let ok = unsafe { d.get_query_pool_results(self.pools[slot], 0, &mut ticks, vk::QueryResultFlags::TYPE_64) }.is_ok();
        if !ok {
            return;
        }
        super::subtrace::gpu(self.values[slot], ticks[0], ticks[labels.len() - 1]);
        for (i, label) in labels.iter().enumerate().take(labels.len() - 1) {
            let ns = ticks[i + 1].saturating_sub(ticks[i]) as f64 * self.period;
            let e = self.totals.entry(label.clone()).or_default();
            e.0 += ns;
            e.1 += 1;
        }
        self.submissions += 1;
        if self.submissions.is_multiple_of(REPORT_EVERY) {
            let now = crate::nvn::presents();
            let frames = now.saturating_sub(self.last_frames).max(1) as f64;
            self.last_frames = now;
            let mut v: Vec<(&String, &(f64, u64))> = self.totals.iter().collect();
            v.sort_by(|a, b| b.1.0.total_cmp(&a.1.0));
            let total: f64 = self.totals.values().map(|t| t.0).sum();
            let per = |ns: f64| ns / 1e6 / frames;
            let top: Vec<String> = v.iter().take(14).map(|(l, (ns, n))| format!("{:.2} ms ({n}x) {l}", per(*ns))).collect();
            eprintln!("[gpuprof] {:.1} ms GPU a frame over {frames} frames; top: {}", per(total), top.join(" | "));
            self.totals.clear();
        }
    }

    /// SWRC_SUBTRACE: the GPU clock against CLOCK_MONOTONIC, for GPU times
    /// on the timeline (needs VK_EXT_calibrated_timestamps, enabled then).
    pub fn calibrate(&self, dev: &super::Device) {
        if !super::subtrace::wanted() || !cfg!(target_os = "linux") {
            return;
        }
        let ext = ash::ext::calibrated_timestamps::Device::new(&dev.instance, &dev.device);
        let info = [
            vk::CalibratedTimestampInfoEXT::default().time_domain(vk::TimeDomainEXT::DEVICE),
            vk::CalibratedTimestampInfoEXT::default().time_domain(vk::TimeDomainEXT::CLOCK_MONOTONIC),
        ];
        match unsafe { ext.get_calibrated_timestamps(&info) } {
            Ok((t, dev_ns)) => {
                eprintln!("[subtrace] GPU clock calibrated (deviation {dev_ns} ns)");
                super::subtrace::calibrate(t[0], t[1], self.period);
            }
            Err(e) => eprintln!("[subtrace] no calibrated timestamps ({e})"),
        }
    }

    pub fn destroy(&mut self, d: &ash::Device) {
        for p in self.pools.drain(..) {
            unsafe { d.destroy_query_pool(p, None) };
        }
    }
}
