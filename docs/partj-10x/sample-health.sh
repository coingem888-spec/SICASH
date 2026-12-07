#!/bin/bash
# Part I baseline sampler: poll health on all 3 RPCs every 30s for ~35 min.
# Read-only. Output: TSV with one row per sample per node.
OUT=/home/hatch/workspace/sicash/docs/partj-10x/raw-health-samples.tsv
BIN=/home/hatch/workspace/sicash-parti-binary/sicash-node
echo -e "sample_utc\tsample_plus07\tnode\trpc\theight\tstate_root\tpeers\tmempool\tuptime_secs\tsecs_since_last_block\thealthy" > "$OUT"
# also a ps snapshot log
PSOUT=/home/hatch/workspace/sicash/docs/partj-10x/raw-ps-samples.tsv
echo -e "sample_utc\tnode\tpid\tpct_cpu\trss_kb\tetime" > "$PSOUT"
for i in $(seq 1 70); do
  UTC=$(date -u +%Y-%m-%dT%H:%M:%S)
  P07=$(TZ=Asia/Saigon date +%Y-%m-%dT%H:%M:%S)
  for spec in "vm 127.0.0.1:9444" "demo 127.0.0.1:9445" "bootstrap 127.0.0.1:19443"; do
    set -- $spec; node=$1; rpc=$2
    H=$($BIN health --rpc "$rpc" 2>/dev/null)
    height=$(echo "$H" | awk -F': ' '/^height:/{print $2}')
    root=$(echo "$H" | awk -F': ' '/^state_root:/{print $2}')
    peers=$(echo "$H" | awk -F': ' '/^peers:/{print $2}')
    mem=$(echo "$H" | awk -F': ' '/^mempool_txs:/{print $2}')
    up=$(echo "$H" | awk -F': ' '/^uptime_secs:/{print $2}')
    sslb=$(echo "$H" | awk -F': ' '/^seconds_since_last_block:/{print $2}')
    ok=$(echo "$H" | awk -F': ' '/^healthy:/{print $2}')
    echo -e "${UTC}\t${P07}\t${node}\t${rpc}\t${height}\t${root}\t${peers}\t${mem}\t${up}\t${sslb}\t${ok}" >> "$OUT"
  done
  # ps snapshot every 5th sample (~2.5 min)
  if [ $((i % 5)) -eq 1 ]; then
    for pid in 1970 1977; do
      # resolve pid by datadir in case of restart
      :
    done
    ps -eo pid,pcpu,rss,etime,args | grep 'sicash-node run' | grep -v grep | while read -r pid cpu rss etime rest; do
      node=unknown
      case "$rest" in *vm-join-parti*) node=vm;; *demo-parti*) node=demo;; esac
      echo -e "${UTC}\t${node}\t${pid}\t${cpu}\t${rss}\t${etime}" >> "$PSOUT"
    done
  fi
  sleep 30
done
echo "SAMPLER DONE $(date -u +%FT%T)" >> "$OUT"
