//! Dump a GigE camera's full GenICam feature tree — names, types, current
//! values, ranges, writability, and enum options. Uses only the control channel
//! (no streaming), so it works even when the GVSP stream is blocked.
//!
//!   cargo run --example gev_features --features gev -- 192.168.0.2
//!
//! A second positional argument overrides the GVCP port (default 3956), so this
//! can target a simulator: `… -- 127.0.0.1 3957`.

// The app-owned GigE transport lives in the binary crate, which is not a
// library, so pull the module in by path for this standalone example.
#[path = "../src/gige/mod.rs"]
#[allow(dead_code)]
mod gige;

use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use cameleon_genapi::interface::{IBoolean, ICategory, IEnumeration, IFloat, IInteger};
use cameleon_genapi::store::{DefaultCacheStore, DefaultNodeStore, DefaultValueStore, NodeId, NodeStore};
use cameleon_genapi::ValueCtxt;

use gige::gvcp::{self, Device};

struct Bridge<'a> {
    dev: &'a mut Device,
}
impl cameleon_genapi::Device for Bridge<'_> {
    fn read_mem(&mut self, a: i64, buf: &mut [u8]) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let d = self.dev.read_mem(a as u64, buf.len())?;
        let n = buf.len().min(d.len());
        buf[..n].copy_from_slice(&d[..n]);
        Ok(())
    }
    fn write_mem(&mut self, a: i64, d: &[u8]) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        self.dev.write_mem(a as u64, d)?;
        Ok(())
    }
}

fn main() -> anyhow::Result<()> {
    let ip: Ipv4Addr = std::env::args().nth(1).unwrap_or_else(|| "192.168.0.2".into()).parse()?;
    let port: u16 = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(gvcp::GVCP_PORT);
    let mut dev = Device::open(SocketAddr::new(IpAddr::V4(ip), port))
        .map_err(|e| anyhow::anyhow!("open {ip}:{port}: {e}"))?;
    dev.claim_control().map_err(|e| anyhow::anyhow!("claim control: {e}"))?;

    let (store, mut ctxt) = load_genapi(&mut dev)?;
    let root = store.id_by_name("Root").ok_or_else(|| anyhow::anyhow!("no Root category"))?;
    let mut b = Bridge { dev: &mut dev };
    let mut seen = std::collections::HashSet::new();
    walk(root, &store, &mut b, &mut ctxt, 0, &mut seen);

    let _ = b.dev.release_control();
    Ok(())
}

fn walk(
    nid: NodeId,
    store: &DefaultNodeStore,
    dev: &mut Bridge,
    ctxt: &mut ValueCtxt<DefaultValueStore, DefaultCacheStore>,
    depth: usize,
    seen: &mut std::collections::HashSet<u32>,
) {
    let name = nid.name(store).to_string();
    let pad = "  ".repeat(depth);

    if let Some(cat) = nid.as_icategory_kind(store) {
        println!("{pad}[{name}]");
        for &child in cat.nodes(store) {
            let raw = format!("{child:?}");
            if seen.insert(hash(&raw)) {
                walk(child, store, dev, ctxt, depth + 1, seen);
            }
        }
        return;
    }

    if let Some(en) = nid.as_ienumeration_kind(store) {
        let w = en.is_writable(dev, store, ctxt).unwrap_or(false);
        let cur = en.current_entry(dev, store, ctxt).ok()
            .and_then(|e| e.expect_enum_entry(store).ok().map(|x| x.symbolic().to_string()))
            .unwrap_or_default();
        let opts: Vec<String> = en.entries(store).iter()
            .filter_map(|e| e.expect_enum_entry(store).ok().map(|x| x.symbolic().to_string()))
            .collect();
        println!("{pad}{name}: enum = {cur} {}  options=[{}]", rw(w), opts.join(", "));
    } else if let Some(i) = nid.as_iinteger_kind(store) {
        let w = i.is_writable(dev, store, ctxt).unwrap_or(false);
        let v = i.value(dev, store, ctxt).unwrap_or(0);
        let lo = i.min(dev, store, ctxt).unwrap_or(0);
        let hi = i.max(dev, store, ctxt).unwrap_or(0);
        let unit = i.unit(store).unwrap_or("");
        println!("{pad}{name}: int = {v} [{lo}..{hi}] {unit} {}", rw(w));
    } else if let Some(f) = nid.as_ifloat_kind(store) {
        let w = f.is_writable(dev, store, ctxt).unwrap_or(false);
        let v = f.value(dev, store, ctxt).unwrap_or(0.0);
        let lo = f.min(dev, store, ctxt).unwrap_or(0.0);
        let hi = f.max(dev, store, ctxt).unwrap_or(0.0);
        let unit = f.unit(store).unwrap_or("");
        println!("{pad}{name}: float = {v:.3} [{lo:.3}..{hi:.3}] {unit} {}", rw(w));
    } else if let Some(bn) = nid.as_iboolean_kind(store) {
        let w = bn.is_writable(dev, store, ctxt).unwrap_or(false);
        let v = bn.value(dev, store, ctxt).unwrap_or(false);
        println!("{pad}{name}: bool = {v} {}", rw(w));
    } else if nid.as_icommand_kind(store).is_some() {
        println!("{pad}{name}: command");
    } else {
        println!("{pad}{name}: (other)");
    }
}

fn rw(w: bool) -> &'static str { if w { "(writable)" } else { "(read-only)" } }
fn hash(s: &str) -> u32 { s.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619)) }

fn load_genapi(dev: &mut Device)
    -> anyhow::Result<(DefaultNodeStore, ValueCtxt<DefaultValueStore, DefaultCacheStore>)>
{
    let raw = dev.read_mem(0x0200, 512).map_err(|e| anyhow::anyhow!("READMEM First-URL: {e}"))?;
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len()); // cut at NUL; tail may be garbage
    let url = String::from_utf8_lossy(&raw[..end]);
    let url = url.trim();
    let url = url.split('?').next().unwrap_or(url); // drop "?SchemaVersion=…"
    let rest = url.strip_prefix("Local:").or_else(|| url.strip_prefix("local:"))
        .ok_or_else(|| anyhow::anyhow!("unsupported URL: {url}"))?;
    let mut parts = rest.split(';');
    let filename = parts.next().unwrap_or_default().trim().to_string();
    let addr = u64::from_str_radix(parts.next().unwrap_or("0").trim().trim_start_matches("0x"), 16)?;
    let len = usize::from_str_radix(parts.next().unwrap_or("0").trim().trim_start_matches("0x"), 16)?;
    let mut bytes = Vec::with_capacity(len);
    let mut off = 0;
    while off < len {
        let want = 512.min(len - off);
        let req = (want + 3) & !3; // GVCP READMEM count must be 4-byte aligned
        let part = dev.read_mem(addr + off as u64, req).map_err(|e| anyhow::anyhow!("READMEM: {e}"))?;
        bytes.extend_from_slice(&part[..want.min(part.len())]);
        off += want;
    }
    let xml = if filename.to_ascii_lowercase().ends_with(".zip") {
        let mut a = zip::ZipArchive::new(std::io::Cursor::new(bytes))?;
        let mut s = String::new();
        for i in 0..a.len() {
            let mut e = a.by_index(i)?;
            if e.name_raw().to_ascii_lowercase().ends_with(b".xml") { e.read_to_string(&mut s)?; break; }
        }
        s
    } else { String::from_utf8(bytes)? };
    let (_rd, store, ctxt) = cameleon_genapi::builder::GenApiBuilder::<DefaultNodeStore, DefaultValueStore, DefaultCacheStore>::default()
        .build(&xml).map_err(|e| anyhow::anyhow!("genapi parse: {e}"))?;
    Ok((store, ctxt))
}
