set -e
W=${W:-/tmp/dvbt-oracle}; mkdir -p $W; D=$(cd "$(dirname "$0")" && pwd)
for cfg in "8k 64qam 2/3 1/32" "2k 64qam 2/3 1/32" "8k 16qam 3/4 1/8" "2k qpsk 1/2 1/4" "8k 64qam 5/6 1/16" "2k 16qam 7/8 1/32" "8k qpsk 7/8 1/4"; do
  set -- $cfg
  $D/../../target/release/examples/compare $1 $2 $3 $4 $W/in.ts $W/ours.cf32 6000
  /usr/bin/python3.12 $D/gr_ref.py $1 $2 $3 $4 $W/in.ts $W/gr.cf32 2>/dev/null >/dev/null
  echo "== $cfg"; /usr/bin/python3.12 $D/cmp.py $1 $4 $W/ours.cf32 $W/gr.cf32
done
