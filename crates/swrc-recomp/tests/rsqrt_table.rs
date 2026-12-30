//! swrc_runtime.h's FRSQRTE estimate table matches the reference search
//! (RecipSqrtEstimate) it replaced, for every input the helpers pass it.

fn reference(s: i64) -> i64 {
    let a = if s < 256 { s * 2 + 1 } else { ((s >> 1) << 1) * 2 + 2 };
    let mut b = 512;
    while a * (b + 1) * (b + 1) < (1 << 28) {
        b += 1;
    }
    (b + 1) / 2
}

#[test]
fn rsqrt_table_matches_reference_search() {
    let h = swrc_recomp::emit::RUNTIME_H;
    let start = h.find("swrc_rsqrt_tab[384] = {").expect("table in swrc_runtime.h");
    let body = &h[start..];
    let body = &body[body.find('{').unwrap() + 1..body.find("};").unwrap()];
    let tab: Vec<i64> = body.split(',').map(str::trim).filter(|t| !t.is_empty()).map(|t| t.parse().unwrap()).collect();
    assert_eq!(tab.len(), 384);
    assert!(h.contains("return 256 + swrc_rsqrt_tab[s - 128];"));
    for s in 128..512 {
        assert_eq!(256 + tab[(s - 128) as usize], reference(s), "s = {s}");
    }
}
