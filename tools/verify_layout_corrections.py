"""Independently test model corrections on a committed Rust server snapshot.

No working Rust source, SQLite, Android data or running server is modified.
The optional revision defaults to the v6 commit requested for peer review.
"""
from pathlib import Path
import argparse
import os
import subprocess
import sys
import tempfile

from verify_layout_migration import CASES as MIGRATION_CASES

ROOT = Path(__file__).resolve().parents[1]
CASES = r'''
#[cfg(test)]
mod review_correction_review {
    use super::*;
    const CHANGES: [(i64, i64, i64);4] =
        [(2008,5,4),(2027,5,4),(2034,4,5),(2014,2,3)];

    fn old_prop(id:i64) -> Value {
        let old:Value=serde_json::from_str(include_str!(
            "../tests/fixtures/reconstructed-map-v5-props.json")).unwrap();
        let mut p=old.as_array().unwrap().iter()
            .find(|q|q["id"]==id).unwrap().clone();
        p["s"]=0.into(); p["ts"]=0.into(); p["tsD"]=0.into();
        p
    }
    fn profile(props:Value) -> Value {
        let mut p:Value=serde_json::from_str(include_str!(
            "../tests/fixtures/apk-start-profile.json")).unwrap();
        p["ps"]=props; p["revMapVersion"]=5.into();
        p["revBoundsVersion"]=1.into(); p["pLST"]=99999999.into();
        p
    }
    #[test]
    fn exact_fingerprint_changes_only_prefab_and_repeat_is_idempotent() {
        for (id,old,new) in CHANGES {
            let q=old_prop(id); assert_eq!(q["pT"],old);
            let mut p=profile(json!([q.clone()]));
            let before=p.clone();
            initialize(&mut p).unwrap();
            let mut expected=q; expected["pT"]=new.into();
            assert_eq!(p["ps"].as_array().unwrap().iter()
                .find(|q|q["id"]==id),Some(&expected),"id {id}");
            // Every top-level field except ps and layout version must survive.
            let mut other=p.clone(); other["ps"]=before["ps"].clone();
            other["revMapVersion"]=before["revMapVersion"].clone();
            assert_eq!(other,before,"non-layout fields changed for {id}");
            let once=p.clone(); initialize(&mut p).unwrap(); assert_eq!(p,once);
        }
    }
    #[test]
    fn different_fingerprint_or_busy_state_is_never_corrected() {
        for (id,_,_) in CHANGES {
            for field in ["id","ty","pT","x","y","s"] {
                let mut q=old_prop(id);
                q[field]=match field {
                    "id"=>json!(90001),
                    "ty"=>json!(0),
                    "pT"=>json!(1),
                    "x"=>json!(q["x"].as_i64().unwrap()+100),
                    "y"=>json!(q["y"].as_i64().unwrap()+100),
                    "s"=>json!(1),
                    _=>unreachable!(),
                };
                q["ts"]=12345.into(); q["tsD"]=67890.into();
                let key=q["id"].clone(); let mut p=profile(json!([q.clone()]));
                initialize(&mut p).unwrap();
                assert_eq!(p["ps"].as_array().unwrap().iter()
                    .find(|a|a["id"]==key),Some(&q),"id {id} changed field {field}");
            }
        }
    }
    #[test]
    fn cleared_corrected_props_are_not_recreated() {
        // Nonempty ps exercises migration; absent corrected objects stay absent.
        let survivor=json!({"id":90001,"ty":0,"pT":1,"x":1800,"y":1800,
            "tL":0,"s":0,"ts":0,"tsD":0});
        let mut p=profile(json!([survivor]));
        initialize(&mut p).unwrap();
        for (id,_,_) in CHANGES {
            assert!(!p["ps"].as_array().unwrap().iter().any(|q|q["id"]==id));
        }
    }
}
'''

def git(*args):
    return subprocess.check_output(["git",*args],cwd=ROOT)

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--revision",default="a1187bb")
    args=parser.parse_args()
    revision=git("rev-parse","--verify",args.revision+"^{commit}").decode().strip()
    paths=git("ls-tree","-r","--name-only",revision,"--","server").decode().splitlines()
    parent=ROOT/".tools";parent.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="correction-review-",dir=parent) as temp:
        checkout=Path(temp)
        for path in paths:
            rel=Path(path).relative_to("server")
            if str(rel) not in ("Cargo.toml","Cargo.lock") and rel.parts[0] not in ("src","data","tests"):
                continue
            dest=checkout/rel;dest.parent.mkdir(parents=True,exist_ok=True)
            dest.write_bytes(git("show",revision+":"+path))
        with (checkout/"src/map.rs").open("a",encoding="utf-8") as stream:
            stream.write(MIGRATION_CASES+CASES)
        env=os.environ.copy();env["CARGO_TARGET_DIR"]=str(ROOT/".tools/target-smoke")
        print("Testing committed snapshot",revision,flush=True)
        return subprocess.run(["cargo","test","--offline","--locked","--manifest-path",
            str(checkout/"Cargo.toml"),"--bin","ttc-revival-server","review_","--","--nocapture"],
            cwd=checkout,env=env,timeout=240).returncode

if __name__=="__main__":
    sys.exit(main())
