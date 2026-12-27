//! fire <file> <conns> <threads>: sends the requests in `file` (node u8, length u32 le, bytes), each connection to one node.
use std::{collections::BTreeMap, fs, sync::{atomic::{AtomicUsize, Ordering::Relaxed}, Arc}, time::{Duration, Instant}};
use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpStream};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (conns, threads): (usize, usize) = (a[2].parse().unwrap(), a[3].parse().unwrap());
    let hosts: Vec<String> = std::env::var("HOSTS").unwrap().split(',').map(Into::into).collect();
    let bytes: &'static [u8] = Box::leak(fs::read(&a[1]).unwrap().into_boxed_slice());
    let mut by: Vec<Vec<&'static [u8]>> = vec![vec![]; hosts.len()];
    let (mut at, mut n) = (0, 0);
    while at < bytes.len() {
        let len = u32::from_le_bytes(bytes[at + 1..at + 5].try_into().unwrap()) as usize;
        by[bytes[at] as usize].push(&bytes[at + 5..at + 5 + len]); at += 5 + len; n += 1;
    }
    let by: Arc<Vec<(Vec<&'static [u8]>, AtomicUsize)>> = Arc::new(by.into_iter().map(|v| (v, AtomicUsize::new(0))).collect());
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(threads).enable_all().build().unwrap();
    rt.block_on(async {
        let mut socks = vec![];
        for c in 0..conns { let h = c % hosts.len(); let s = TcpStream::connect((hosts[h].as_str(), 9001 + h as u16)).await.unwrap(); s.set_nodelay(true).unwrap(); socks.push((h, s)); }
        let cpu0 = cpu(); let t0 = Instant::now();
        let tasks: Vec<_> = socks.into_iter().map(|(h, mut s)| { let by = by.clone(); tokio::spawn(async move {
            let mut lat = vec![]; let mut codes: BTreeMap<String, usize> = BTreeMap::new(); let mut buf = vec![0u8; 16384];
            loop {
                let (list, next) = &by[h]; let Some(req) = list.get(next.fetch_add(1, Relaxed)) else { break };
                let t = Instant::now();
                let code = match tokio::time::timeout(Duration::from_secs(20), one(&mut s, req, &mut buf)).await { Ok(Ok(c)) => c, Ok(Err(e)) => e.to_string(), Err(_) => "timeout".into() };
                let ok = code == "200"; *codes.entry(code.clone()).or_default() += 1;
                if ok { lat.push(t.elapsed()); } else if !code.chars().all(|c| c.is_ascii_digit()) { break }
            }
            (lat, codes) }) }).collect();
        let (mut lat, mut codes) = (vec![], BTreeMap::new());
        for t in tasks { let (l, c) = t.await.unwrap(); lat.extend(l); for (k, v) in c { *codes.entry(k).or_insert(0) += v; } }
        let el = t0.elapsed().as_secs_f64(); let used = cpu() - cpu0; lat.sort();
        let q = |p: f64| lat.get((lat.len() as f64 * p) as usize).map_or(0.0, |d| d.as_secs_f64() * 1e3);
        println!("fire c{conns} of {n}: {:.0}/s p50 {:.0} p99 {:.0} ms max {:.0} | sender {:.2} cores | {codes:?}", lat.len() as f64 / el, q(0.5), q(0.99), q(0.9999), used / el);
    });
}
fn cpu() -> f64 { let s = fs::read_to_string("/proc/self/stat").unwrap(); let f: Vec<&str> = s.rsplit(')').next().unwrap().split_whitespace().collect(); (f[11].parse::<f64>().unwrap() + f[12].parse::<f64>().unwrap()) / 100.0 }
async fn one(s: &mut TcpStream, req: &[u8], buf: &mut [u8]) -> std::io::Result<String> {
    s.write_all(req).await?; let mut have = 0;
    loop {
        let got = s.read(&mut buf[have..]).await?; if got == 0 { return Err(std::io::Error::other("closed")); } have += got;
        if let Some(end) = buf[..have].windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
            let len: usize = head.lines().find_map(|l| l.strip_prefix("content-length:")).map_or(0, |v| v.trim().parse().unwrap());
            while have < end + 4 + len { let got = s.read(&mut buf[have..]).await?; if got == 0 { return Err(std::io::Error::other("cut")); } have += got; }
            return Ok(head[9..12].to_string());
        }
    }
}
