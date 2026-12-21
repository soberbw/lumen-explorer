use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use lumen_core::sort::sort_entries;
use lumen_core::SortSpec;
use lumen_index::{GlobalIndex, SearchQuery};
use lumen_platform::listing::list_dir_all;
use lumen_platform::transfer::{
    ConflictAction, TransferControl, TransferOp, VerifyMode, build_transfer_plan, execute_transfer,
};

pub fn run_headless_bench(temp_root: &Path, keep_files: bool) -> anyhow::Result<()> {
    println!("=== Lumen 性能基准测试 (隔离目录: {}) ===", temp_root.display());
    let dir_100k = temp_root.join("bench_100k");
    fs::create_dir_all(&dir_100k)?;

    let t_gen = Instant::now();
    for i in 0..100_000usize {
        let name = if i % 20 == 0 {
            format!("设计方案_{i:06}.txt")
        } else {
            format!("file_{i:06}.dat")
        };
        File::create(dir_100k.join(name))?;
    }
    println!(
        "[生成] 100,000 个测试文件耗时: {} ms",
        t_gen.elapsed().as_millis()
    );

    // Warm-up + 3 measured runs of directory enumeration + natural sort
    let _ = list_dir_all(&dir_100k)?;
    let mut list_times = Vec::new();
    let mut sort_times = Vec::new();
    for _ in 0..3 {
        let t0 = Instant::now();
        let mut entries = list_dir_all(&dir_100k)?;
        let list_ms = t0.elapsed().as_millis();
        let t1 = Instant::now();
        sort_entries(&mut entries, SortSpec::default());
        let sort_ms = t1.elapsed().as_millis();
        list_times.push(list_ms);
        sort_times.push(sort_ms);
    }
    list_times.sort();
    sort_times.sort();
    println!(
        "[十万文件目录加载] FindFirstFileExW 枚举中位耗时: {} ms (全部: {:?}), 自然排序中位耗时: {} ms",
        list_times[1], list_times, sort_times[1]
    );

    // Index build + Pinyin query
    let idx = GlobalIndex::new();
    let t_idx = Instant::now();
    idx.load_or_build_async(Some(vec![dir_100k.clone()]));
    while idx.stats().indexing {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let idx_ms = t_idx.elapsed().as_millis();
    let stats = idx.stats();

    // Measure query across 3 trials for stable median
    let mut query_us = Vec::new();
    let mut hit_len = 0usize;
    for _ in 0..3 {
        let t_q = Instant::now();
        let hits = idx.search(&SearchQuery {
            text: "sjfa".into(),
            scope: Some(dir_100k.clone()),
            category: None,
            include_hidden: false,
            limit: 100,
        });
        hit_len = hits.len();
        query_us.push(t_q.elapsed().as_micros());
    }
    query_us.sort();
    println!(
        "[索引与拼音搜索] {} 条目索引构建: {} ms; 拼音首字母 'sjfa' 命中 {} 条中位耗时: {:.2} ms (全部: {:?} us)",
        stats.total_items,
        idx_ms,
        hit_len,
        query_us[1] as f64 / 1000.0,
        query_us
    );

    // Small-files copy benchmark (2,000 files)
    let copy_src = temp_root.join("copy_src");
    let copy_dst = temp_root.join("copy_dst");
    fs::create_dir_all(&copy_src)?;
    fs::create_dir_all(&copy_dst)?;
    for i in 0..2000usize {
        let mut f = File::create(copy_src.join(format!("item_{i:04}.txt")))?;
        f.write_all(b"lumen copy benchmark payload")?;
    }
    let srcs = vec![copy_src.clone()];
    let (dirs, files, _) = build_transfer_plan(
        &srcs,
        &copy_dst,
        TransferOp::Copy,
        &[],
        ConflictAction::Replace,
    )?;
    let ctrl = TransferControl::new();
    let t_cp = Instant::now();
    execute_transfer(
        TransferOp::Copy,
        &copy_dst,
        &dirs,
        &files,
        VerifyMode::Quick,
        &ctrl,
    )?;
    println!(
        "[批量小文件传输] 2,000 文件 CopyFile2 + Quick 校验耗时: {} ms",
        t_cp.elapsed().as_millis()
    );

    // Large file (64 MB) copy benchmark
    let big_src = temp_root.join("big_64mb.bin");
    let big_dst_dir = temp_root.join("big_dst");
    fs::create_dir_all(&big_dst_dir)?;
    {
        let mut f = File::create(&big_src)?;
        let chunk = vec![0x5Au8; 1024 * 1024];
        for _ in 0..64 {
            f.write_all(&chunk)?;
        }
    }
    let (bd, bf, _) = build_transfer_plan(
        &[big_src],
        &big_dst_dir,
        TransferOp::Copy,
        &[],
        ConflictAction::Replace,
    )?;
    let ctrl2 = TransferControl::new();
    let t_big = Instant::now();
    execute_transfer(
        TransferOp::Copy,
        &big_dst_dir,
        &bd,
        &bf,
        VerifyMode::Off,
        &ctrl2,
    )?;
    let big_ms = t_big.elapsed().as_millis().max(1);
    let mb_s = 64.0 / (big_ms as f64 / 1000.0);
    println!("[大文件传输] 64 MB CopyFile2 耗时: {} ms ({:.1} MB/s)", big_ms, mb_s);

    // Fast Recycle vs cleanup
    if !keep_files {
        let _ = fs::remove_dir_all(temp_root);
    }
    let _ = AtomicBool::new(false);
    println!("=== 基准测试完成 ===");
    Ok(())
}
