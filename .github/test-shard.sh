#!/usr/bin/env bash
# Prints the `--test` arguments of shard $1 (1-based) out of $2 for the server's
# integration tests, balanced by how long each file takes (seconds: the "finished
# in" of its binary in the log of the test jobs). A file missing from the table
# counts as 15 s: new test files land in some shard without editing this script.
# Shard 1 starts with 80 s: it also builds and runs the unit tests and the other
# crates.
set -euo pipefail
shard=$1 total=$2
cd "$(dirname "$0")/../crates/forgust-server/tests"

declare -A secs=(
  [m3_merge_requests]=133 [m28_workflows]=84 [m6_everyday]=77 [m7_v1]=76
  [m10_ci_keywords]=74 [m27_forgust_runner]=68 [m24_smart_view]=67
  [m11_merge_trains]=54 [m26_bot]=48 [m9_registry]=44 [m13_admin]=42 [m4_ci]=41
  [m5_import]=36 [services]=35 [m1_repos]=34 [m2_browse]=31 [m7_ci]=31
  [m32_revert]=30 [m19_code_search]=28 [m22_audit]=27 [m31_install_card]=27
  [m33_packages]=26 [m8_review]=24 [m23_supply_chain]=22 [m25_analytics]=21
  [m20_mirrors]=19 [m18_sso]=18 [m20_ai_review]=18 [m8_hardening]=18
  [m16_security]=16 [m20_webauthn]=16 [m24_extra_emails]=13 [m12_renovate]=11
  [m21_confidential]=11 [m5_issues]=11 [m32_sign_in_refusals]=10 [m15_quotas]=9
  [m17_mcp]=9 [m14_archive]=7 [m29_docker_executor]=6 [m30_runner_admin]=6
  [m5_api_v4]=5 [m5_tools]=1
)

for f in *.rs; do
  name=${f%.rs}
  echo "${secs[$name]:-15} $name"
done | sort -k1,1nr -k2 | awk -v shard="$shard" -v total="$total" '
  BEGIN { load[1] = 80 }
  {
    best = 1
    for (s = 2; s <= total; s++) if (load[s] < load[best]) best = s
    load[best] += $1
    if (best == shard) printf "--test %s ", $2
  }'
echo
