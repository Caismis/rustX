import os
import shutil
import subprocess
from pathlib import Path

for variant, typ, lib in [
    ("new", "Session", "rustx_transcript"),
    ("base", "SqliteConversationStore", "rustx_types"),
]:
    crates = Path(variant) / "crates"
    package = (
        "rustx-session"
        if (crates / "rustx-session/src/sqlite").is_dir()
        else "rustx-durable"
    )
    root = crates / package
    src = root / "src/sqlite"

    def extract(file, key, src=src):
        s = (src / file).read_text()
        start = s.index(key)
        return s[start : s.index("\n}", start) + 2]

    text = f"""use rustx_durable::sqlite::{typ};
use rustx_durable::*;
use rustx_identity::{{ConversationId,MessageId}};
use {lib}::message::{{types::*,content::TextBlock}};
use chrono::{{TimeZone,Utc}};
fn main(){{
    let a:Vec<_>=std::env::args().collect();
    let store={typ}::open(ConversationId::new(a[1].as_str()),std::path::Path::new(&a[2])).unwrap();
    let n:usize=a[3].parse().unwrap();
    let mut rows=vec![user_message("seed","seed")];
    rows.extend((1..n).map(|i| user_message(&format!("history-{{i}}"),"unselected")));
    store.append_canonical_batch(&rows).unwrap();
    select_fixed_seed(&store);
}}
"""
    text += extract("test_support.rs", "pub fn user_message")
    text += extract("bounded_work_tests.rs", "fn select_fixed_seed")
    if variant == "new":
        text += extract("bounded_work_tests.rs", "fn select_seed")
    if variant == "base":
        text = text.replace(
            "store.conversation_id()",
            "rustx_durable::ConversationStore::conversation_id(store)",
        )
    out = root / "examples/deep_seed.rs"
    out.parent.mkdir(exist_ok=True)
    out.write_text(
        text.replace("crate::", "rustx_durable::").replace(
            "rustx_durable", package.replace("-", "_")
        )
    )
    subprocess.run(
        ["cargo", "build", "--locked", "--features", "test-hooks", "--example", "deep_seed", "-p", package],
        cwd=variant,
        check=True,
    )
    shutil.copy(
        Path(os.environ["CARGO_TARGET_DIR"]) / "debug/examples/deep_seed",
        "seed-" + variant,
    )
