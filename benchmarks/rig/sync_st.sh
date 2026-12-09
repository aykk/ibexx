#!/bin/bash
# copies the rig files of tests S and T from the windows copy to the wsl side, and the prereg with
# them. it copies nothing of test R's: R's scripts are read while R runs, and its recorder reloads
# its addon when that file changes.
B=$HOME/ibexx-eval/bench
W=/mnt/c/Users/USER/dev/ibexx/bench
for f in rec_addon_st.py rec_st.sh cost_st.py setup_st.sh \
         gen_t.py check_t.py selfcheck_t.py drive_t.py run_t.sh practice_t.sh chain_t.sh collect_t.py \
         prep_s.py prep_s.sh score_s.py score_fm_s.py holdout_fm_s.py run_s.sh grade_s.py collect_s.py chain_s.sh headroom_s.sh PREREG.md; do
  [ -f "$W/rig/$f" ] && tr -d '\r' < "$W/rig/$f" > "$B/rig/$f.new" && mv "$B/rig/$f.new" "$B/rig/$f" && echo "  $f"
done
for f in rec_addon_st.py cost_st.py gen_t.py check_t.py selfcheck_t.py drive_t.py collect_t.py prep_s.py score_s.py score_fm_s.py holdout_fm_s.py grade_s.py collect_s.py; do
  [ -f "$B/rig/$f" ] && { python3 -I -m py_compile "$B/rig/$f" || echo "DOES NOT COMPILE: $f"; }
done
for f in rec_st.sh setup_st.sh prep_s.sh run_t.sh practice_t.sh chain_t.sh run_s.sh chain_s.sh headroom_s.sh; do
  [ -f "$B/rig/$f" ] && { sh -n "$B/rig/$f" || echo "SYNTAX: $f"; }
done
echo synced
