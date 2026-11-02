use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

fn main() -> anyhow::Result<()> {
    println!("Loading tiktoken_rs::o200k_base()...");
    let t_slow_start = std::time::Instant::now();
    let bpe = tiktoken_rs::o200k_base()?;
    let slow_elapsed = t_slow_start.elapsed();
    println!(
        "tiktoken_rs::o200k_base() load time: {:.2}ms",
        slow_elapsed.as_secs_f64() * 1000.0
    );

    let t_fast_start = std::time::Instant::now();
    let _fast_bpe = scout_pack::tokens::init_bpe_fast()?;
    let fast_elapsed = t_fast_start.elapsed();
    println!(
        "scout_pack::tokens::init_bpe_fast() load time: {:.2}ms",
        fast_elapsed.as_secs_f64() * 1000.0
    );
    println!(
        "Speedup: {:.1}x (saving {:.1}ms)",
        slow_elapsed.as_secs_f64() / fast_elapsed.as_secs_f64(),
        (slow_elapsed - fast_elapsed).as_secs_f64() * 1000.0
    );

    // There are 199,998 ordinary token ranks (0..199998) in o200k_base.
    const COUNT: u32 = 199_998;
    let ranks: Vec<u32> = (0..COUNT).collect();
    let tokens: Vec<Vec<u8>> = bpe._decode_native_and_split(ranks).collect();
    assert_eq!(tokens.len(), COUNT as usize);

    let out_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/o200k.bin");
    let mut writer = BufWriter::new(File::create(&out_path)?);

    writer.write_all(&COUNT.to_le_bytes())?;
    for (rank, tok) in tokens.iter().enumerate() {
        let len = tok.len() as u16;
        writer.write_all(&len.to_le_bytes())?;
        writer.write_all(&(rank as u32).to_le_bytes())?;
        writer.write_all(tok)?;
    }
    writer.flush()?;

    println!("Successfully regenerated {}", out_path.display());
    Ok(())
}
