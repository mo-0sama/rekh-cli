use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::tempdir;

fn scout(root: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_scout"));
    c.args(["--root", root.to_str().unwrap()])
        .env("SCOUT_STORE", root.join(".scout"));
    c
}

#[test]
fn test_dupes_detects_copy_pasted_functions_with_renamed_variables() {
    let d = tempdir().unwrap();
    let root = d.path();
    let src = root.join("src");
    fs::create_dir_all(&src).unwrap();

    let fn_a = r#"
pub fn calculate_discount_first(base_price: f64, customer_tier: u32, coupon_active: bool) -> f64 {
    let mut total = base_price;
    if customer_tier > 2 {
        total *= 0.85;
    } else if customer_tier == 2 {
        total *= 0.90;
    } else {
        total *= 0.95;
    }
    if coupon_active {
        total -= 5.0;
    }
    total.max(0.0)
}
"#;

    let fn_b = r#"
pub fn apply_user_rebate(initial_amount: f64, membership_level: u32, voucher_flag: bool) -> f64 {
    let mut result = initial_amount;
    if membership_level > 2 {
        result *= 0.85;
    } else if membership_level == 2 {
        result *= 0.90;
    } else {
        result *= 0.95;
    }
    if voucher_flag {
        result -= 5.0;
    }
    result.max(0.0)
}
"#;

    fs::write(src.join("a.rs"), fn_a).unwrap();
    fs::write(src.join("b.rs"), fn_b).unwrap();

    let mut cmd = scout(root);
    cmd.args(["dupes"]);
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(
        stdout.contains("calculate_discount_first"),
        "must contain fn_a: {stdout}"
    );
    assert!(
        stdout.contains("apply_user_rebate"),
        "must contain fn_b: {stdout}"
    );
    assert!(
        stdout.contains("Group 1 (2 functions"),
        "must group both together: {stdout}"
    );
}

#[test]
fn test_unused_detects_dead_pub_fn_and_ignores_used() {
    let d = tempdir().unwrap();
    let root = d.path();
    let src = root.join("src");
    fs::create_dir_all(&src).unwrap();

    let helpers_code = r#"
pub fn dead_utility_func() -> i32 {
    42
}

pub fn active_utility_func() -> i32 {
    100
}
"#;

    let app_code = r#"
mod helpers;

pub fn execute_workflow() -> i32 {
    helpers::active_utility_func()
}
"#;

    fs::write(src.join("helpers.rs"), helpers_code).unwrap();
    fs::write(src.join("app.rs"), app_code).unwrap();

    let mut cmd = scout(root);
    cmd.args(["unused"]);
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);

    // Unused pub fn should appear as a candidate
    assert!(
        stdout.contains("dead_utility_func"),
        "unused candidate must appear: {stdout}"
    );

    // Used pub fn should NOT appear in unused candidates
    assert!(
        !stdout.contains("active_utility_func"),
        "used function must not be listed as unused: {stdout}"
    );
}
