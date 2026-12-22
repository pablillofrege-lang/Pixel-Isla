//! GPU temperature, as Task Manager reads it: a kernel-mode graphics query
//! (`D3DKMTQueryAdapterInfo`, performance data). No administrator rights, no
//! vendor library and no process of its own; the driver may simply not report
//! it, in which case there is no value.

use windows::Wdk::Graphics::Direct3D::{
    D3DKMT_ADAPTER_PERFDATA, D3DKMT_ADAPTERINFO, D3DKMT_CLOSEADAPTER, D3DKMT_ENUMADAPTERS2,
    D3DKMT_QUERYADAPTERINFO, D3DKMTCloseAdapter, D3DKMTEnumAdapters2, D3DKMTQueryAdapterInfo,
    KMTQAITYPE_ADAPTERPERFDATA,
};

/// Most adapters a PC has in practice (integrated, discrete, virtual ones).
const MAX_ADAPTERS: usize = 16;

/// The driver reports tenths of a degree. Anything outside a believable
/// range is a driver that fills the field with noise.
#[must_use]
pub fn celsius_from_tenths(tenths: u32) -> Option<f32> {
    let celsius = tenths as f32 / 10.0;
    (1.0..=150.0).contains(&celsius).then_some(celsius)
}

/// The hottest GPU the drivers report, in degrees Celsius.
#[must_use]
pub fn temperature() -> Option<f32> {
    let mut adapters = [D3DKMT_ADAPTERINFO::default(); MAX_ADAPTERS];
    let mut list = D3DKMT_ENUMADAPTERS2 {
        NumAdapters: MAX_ADAPTERS as u32,
        pAdapters: adapters.as_mut_ptr(),
    };
    // SAFETY: `pAdapters` points to `NumAdapters` writable entries.
    if unsafe { D3DKMTEnumAdapters2(&mut list) }.0 != 0 {
        return None;
    }
    let count = (list.NumAdapters as usize).min(MAX_ADAPTERS);
    let mut hottest: Option<f32> = None;
    for adapter in &adapters[..count] {
        let mut data = D3DKMT_ADAPTER_PERFDATA::default();
        let mut query = D3DKMT_QUERYADAPTERINFO {
            hAdapter: adapter.hAdapter,
            Type: KMTQAITYPE_ADAPTERPERFDATA,
            pPrivateDriverData: (&raw mut data).cast(),
            PrivateDriverDataSize: size_of::<D3DKMT_ADAPTER_PERFDATA>() as u32,
        };
        // SAFETY: A handle just returned by the enumeration and a buffer of the stated size.
        if unsafe { D3DKMTQueryAdapterInfo(&mut query) }.0 == 0
            && let Some(celsius) = celsius_from_tenths(data.Temperature)
        {
            hottest = Some(hottest.map_or(celsius, |best| best.max(celsius)));
        }
        // SAFETY: Each enumerated handle is ours to close, once.
        let _ = unsafe {
            D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER {
                hAdapter: adapter.hAdapter,
            })
        };
    }
    hottest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tenths_become_degrees_and_noise_is_dropped() {
        assert_eq!(celsius_from_tenths(520), Some(52.0));
        assert_eq!(celsius_from_tenths(0), None);
        assert_eq!(celsius_from_tenths(u32::MAX), None);
    }

    #[test]
    fn the_real_query_never_fails_loudly() {
        // A PC without a reporting driver gives `None`; one with it, a believable value.
        if let Some(celsius) = temperature() {
            assert!((1.0..=150.0).contains(&celsius));
            println!("gpu: {celsius} °C");
        }
    }
}
