use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion};
use sourcemap::SourceMapBuilder;

use symbolic_sourcemapcache::{SourceMapCache, SourceMapCacheWriter, SourcePosition};

/// Builds a cache for a minified file of `lines` lines, where line `i` maps to line `i`
/// of one original file. Each original line has `line_len` bytes, and the map embeds the
/// original source.
fn build_cache(lines: u32, line_len: usize) -> Vec<u8> {
    let minified = "x();\n".repeat(lines as usize);
    let source = format!("{}\n", "a".repeat(line_len - 1)).repeat(lines as usize);

    let mut builder = SourceMapBuilder::new(None);
    let src_id = builder.add_source("original.js");
    builder.set_source_contents(src_id, Some(&source));
    let name_id = builder.add_name("x");
    for line in 0..lines {
        builder.add_raw(line, 0, line, 0, Some(src_id), Some(name_id), false);
    }
    let mut map = Vec::new();
    builder.into_sourcemap().to_writer(&mut map).unwrap();
    let map = String::from_utf8(map).unwrap();

    let writer = SourceMapCacheWriter::new(&minified, &map).unwrap();
    let mut buf = Vec::new();
    writer.serialize(&mut buf).unwrap();
    buf
}

fn bench_lookup(c: &mut Criterion) {
    let mut group = c.benchmark_group("lookup");
    // The same number of lines, with an embedded source of about 10 KB, 100 KB and 1 MB.
    for line_len in [10, 100, 1000] {
        let lines = 1000;
        let buf = build_cache(lines, line_len);
        let cache = SourceMapCache::parse(&buf).unwrap();
        let source_bytes = lines as usize * line_len;

        group.bench_function(BenchmarkId::new("lookup", source_bytes), |b| {
            let mut line = 0;
            b.iter(|| {
                line = (line + 97) % lines;
                cache.lookup(SourcePosition::new(line, 0)).unwrap()
            });
        });
        group.bench_function(BenchmarkId::new("line_contents", source_bytes), |b| {
            let mut line = 0;
            b.iter(|| {
                line = (line + 97) % lines;
                let sl = cache.lookup(SourcePosition::new(line, 0)).unwrap();
                sl.line_contents().unwrap().len()
            });
        });
    }
    group.finish();
}

criterion_group!(benches, bench_lookup);
criterion_main!(benches);
