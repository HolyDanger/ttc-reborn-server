"""Execute regression cases against a temporary copy of the real Rust server.

Never modifies project Rust sources, runtime SQLite, Android, or server processes.
The temporary copy gets extra unit tests; cargo test executes only these tests.
Dependencies are reused from the existing ignored target-smoke build cache.
"""
from pathlib import Path
import os
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
CASES = r'''
#[cfg(test)]
mod review_layout_review {
    use super::*;

    fn old_profile() -> Value {
        let mut p: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/apk-start-profile.json")).unwrap();
        p["revMapVersion"] = 3.into();
        p["revBoundsVersion"] = 1.into();
        p["tSt"] = 1.into();
        p["lUT"] = 1000.into();
        p["pLST"] = 0.into();
        for b in p["bls"].as_array_mut().unwrap() {
            if b["ty"] == 0 { b["l"] = 9.into(); }
        }
        p["ps"] = json!([]);
        p
    }

    #[test]
    fn cleared_v3_forest_stays_empty() {
        let mut p = old_profile();
        p["pLST"] = 99999999.into();
        initialize(&mut p).unwrap();
        assert_eq!(p["ps"].as_array().unwrap().len(), 0,
            "A previously cleared v3 forest must not reappear as a new profile");
        assert_eq!(p["pLST"], 99999999);
    }

    #[test]
    fn regrowth_reusing_removed_maximum_id_survives() {
        let mut p = old_profile();
        let old: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/reconstructed-map-v3-props.json")).unwrap();
        let mut survivor = old.as_array().unwrap().iter()
            .find(|q| q["id"] == 1060).unwrap().clone();
        survivor["s"] = 0.into(); survivor["ts"] = 0.into(); survivor["tsD"] = 0.into();
        // The player cleared other objects, including former maximum 1061.
        p["ps"] = json!([survivor]);
        grow(&mut p, &[json!(0), json!(4), json!(1800), json!(1800)], 1000).unwrap();
        let grown = p["ps"].as_array().unwrap().iter()
            .find(|q| q["id"] == 1061).unwrap().clone();
        initialize(&mut p).unwrap();
        assert_eq!(p["ps"].as_array().unwrap().iter().find(|q| q["id"] == 1061),
            Some(&grown), "Native max+1 reused 1061; migration must preserve this new object");
    }

    #[test]
    fn moving_retained_rock_does_not_overlap_regrowth() {
        let mut p = old_profile();
        p["ps"] = json!([
            {"id":1025,"ty":2,"pT":4,"x":-1400,"y":-1800,"tL":9,"s":0,"ts":0,"tsD":0},
            {"id":1062,"ty":0,"pT":4,"x":-1400,"y":-1500,"tL":9,"s":0,"ts":0,"tsD":0}
        ]);
        // Before migration these footprints only touch: 4x4 vs 2x2, distance 300.
        let collides = |a: &Value, b: &Value| {
            let d = (a["ty"].as_i64().unwrap()+b["ty"].as_i64().unwrap()+4)*50;
            (a["x"].as_i64().unwrap()-b["x"].as_i64().unwrap()).abs()<d &&
            (a["y"].as_i64().unwrap()-b["y"].as_i64().unwrap()).abs()<d
        };
        assert!(!collides(&p["ps"][0], &p["ps"][1]));
        initialize(&mut p).unwrap();
        let props = p["ps"].as_array().unwrap();
        let grown = props.iter().find(|q| q["id"] == 1062).unwrap();
        // v5 may intentionally retire this authored rock. If retained/moved,
        // it must not overlap the grown object; the grown object must survive.
        if let Some(rock) = props.iter().find(|q| q["id"] == 1025) {
            assert!(!collides(rock, grown),
                "Moving retained rock from -1800 to -1700 must account for existing props");
        }
    }
    #[test]
    fn regrown_small_reusing_same_authored_cell_survives() {
        let mut p = old_profile();
        let old: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/reconstructed-map-v3-props.json")).unwrap();
        let mut survivor = old.as_array().unwrap().iter()
            .find(|q| q["id"] == 1004).unwrap().clone();
        survivor["s"] = 0.into(); survivor["ts"] = 0.into(); survivor["tsD"] = 0.into();
        p["ps"] = json!([survivor]);
        // Old Grass1005 pT1 at(800,400) was cleared. Native regrowth chooses
        // the same free cell but DIFFERENT pT2, then max+1 reuses id1005.
        grow(&mut p, &[json!(0), json!(2), json!(800), json!(400)], 1000).unwrap();
        let grown = p["ps"].as_array().unwrap().iter()
            .find(|q| q["id"] == 1005).unwrap().clone();
        initialize(&mut p).unwrap();
        assert_eq!(p["ps"].as_array().unwrap().iter().find(|q| q["id"] == 1005),
            Some(&grown), "A different native regrown prefab in the old cell must survive");
    }

}
'''


def main():
    parent = ROOT / ".tools"
    parent.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="layout-review-", dir=parent) as task_temp:
        checkout = Path(task_temp)
        for name in ("src", "data", "tests"):
            shutil.copytree(ROOT / "server" / name, checkout / name)
        for name in ("Cargo.toml", "Cargo.lock"):
            shutil.copy2(ROOT / "server" / name, checkout / name)
        copied_map = checkout / "src/map.rs"
        with copied_map.open("a", encoding="utf-8") as stream:
            stream.write(CASES)
        env = os.environ.copy()
        env["CARGO_TARGET_DIR"] = str(ROOT / ".tools/target-smoke")
        result = subprocess.run([
            "cargo", "test", "--offline", "--locked", "--manifest-path",
            str(checkout / "Cargo.toml"), "--bin", "ttc-revival-server",
            "review_layout_review", "--", "--nocapture",
        ], cwd=checkout, env=env, timeout=240)
        return result.returncode


if __name__ == "__main__":
    sys.exit(main())
