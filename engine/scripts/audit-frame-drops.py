"""Audit every captured slow present; counter flags are evidence, not exclusive causes.

Usage: python audit-frame-drops.py RUN_DIR PHASES_JSON
Phases: [{"name": "...", "start": seconds, "end": seconds}, ...].
Unannotated intervals remain explicitly unclassified. No gameplay inference
is made from FPS alone. Outputs stay in the supplied evidence directory.
Without route.jsonl, UTC and per-frame RAM alignment are left unknown.
"""
import bisect
import csv
import hashlib
import json
import math
import statistics
import sys
from collections import Counter
from datetime import datetime, timezone
from pathlib import Path


def stamp(value):
    return datetime.fromisoformat(value.replace('Z', '+00:00')).timestamp()


def utc(value):
    return datetime.fromtimestamp(value, timezone.utc).isoformat()


def read_json(path):
    return json.loads(path.read_text(encoding='utf-8-sig'))


def main():
    run = Path(sys.argv[1]).resolve()
    phases_path = Path(sys.argv[2]).resolve()
    phases = sorted(read_json(phases_path), key=lambda p: p['start'])
    for i, phase in enumerate(phases):
        if phase['start'] < 0 or phase['end'] <= phase['start']:
            raise ValueError('Invalid phase range')
        if i and phase['start'] < phases[i-1]['end']:
            raise ValueError('Overlapping phase ranges')
    meta = read_json(run / 'run.json')
    stop = read_json(run / 'stop.json')
    with (run / 'frames.csv').open(encoding='utf-8-sig', newline='') as f:
        rows = [{k: float(v) for k, v in row.items()} for row in csv.DictReader(f)]
    if not rows:
        raise ValueError('Empty frame capture')
    for i, row in enumerate(rows):
        if not all(math.isfinite(v) and v >= 0 for v in row.values()) or row['frame_ms'] <= 0:
            raise ValueError('Non-finite, negative or zero frame data')
        if i and (row['frame'] != rows[i-1]['frame'] + 1 or
                  abs(row['elapsed_ms'] - rows[i-1]['elapsed_ms'] - row['frame_ms']) > .01):
            raise ValueError('Missing or inconsistent frames')
    route_path = run / 'route.jsonl'
    routes = [json.loads(line) for line in route_path.read_text(encoding='utf-8-sig').splitlines() if line.strip()] if route_path.exists() else []
    anchors, route_times = [], []
    for event in routes:
        frame = event['Frame'][-1] if isinstance(event['Frame'], list) else event['Frame']
        at = float(frame.split(',')[1]) / 1000
        event['present_seconds'] = at
        event['observation'] = event.get('Reason') or event.get('Milestone') or event.get('Note') or event.get('Event') or event.get('Input') or 'No observation text'
        route_times.append(at)
        anchors.append(stamp(event['UTC']) - at)
    if route_times != sorted(route_times):
        raise ValueError('Unordered route anchors')
    # A launch timestamp is not a first-present timestamp. Without observed
    # route anchors, leave UTC/RAM correlation unknown rather than inventing it.
    epoch = statistics.median(anchors) if anchors else None
    with (run / 'process.csv').open(encoding='utf-8-sig', newline='') as f:
        memory = list(csv.DictReader(f))
    memory_times = [stamp(m['TimestampUTC']) - epoch for m in memory] if epoch is not None else []
    if memory_times != sorted(memory_times):
        raise ValueError('Unordered RAM samples')
    counters = ['pipeline_wait_ms', 'submit_wait_ms', 'cpu_prepare_ms', 'copyback_ms',
                'guest_frame_wait_ms', 'dxgi_present_ms', 'swap_resize_ms']

    def phase_at(at):
        return next((p['name'] for p in phases if p['start'] <= at < p['end']), 'Unclassified interval')

    def flags(row):
        # These measurements can overlap and cross present boundaries. A flag
        # is a notable associated counter, never a summed critical-path claim.
        threshold = max(25, .4 * row['frame_ms'])
        return [c for c in counters if row[c] >= threshold]

    slow_rows = []
    for row in rows:
        if row['frame_ms'] <= 50:
            continue
        at = row['elapsed_ms'] / 1000
        previous = bisect.bisect_right(route_times, at) - 1
        following = previous + 1
        mi = bisect.bisect_left(memory_times, at)
        nearest = min((i for i in (mi-1, mi) if 0 <= i < len(memory_times)), key=lambda i: abs(memory_times[i] - at), default=None)
        m = memory[nearest] if nearest is not None else None
        slow_rows.append(dict(row,
            phase=phase_at(at), estimated_utc=utc(epoch+at) if epoch is not None else '',
            flags=';'.join(flags(row)) or 'unattributed_by_threshold',
            previous_observation=routes[previous]['observation'] if previous >= 0 else '',
            previous_observation_age_s=at-route_times[previous] if previous >= 0 else '',
            next_observation=routes[following]['observation'] if following < len(routes) else '',
            next_observation_in_s=route_times[following]-at if following < len(routes) else '',
            resident_gib=float(m['WorkingSetMB'])/1024 if m else '',
            private_commit_gib=float(m['PrivateMB'])/1024 if m else '',
            host_available_gib=float(m['HostAvailablePhysicalMB'])/1024 if m else '',
            ram_sample_offset_s=memory_times[nearest]-at if nearest is not None else ''))
    slow_path = run / 'all-slow-frames.csv'
    if slow_rows:
        with slow_path.open('w', newline='', encoding='utf-8') as f:
            writer = csv.DictWriter(f, fieldnames=list(slow_rows[0]))
            writer.writeheader()
            writer.writerows(slow_rows)

    def stats(selected):
        times = sorted(r['frame_ms'] for r in selected)
        n = math.ceil(len(times)*.01)
        return dict(frames=len(times), elapsed_seconds=sum(times)/1000,
                    average_fps=1000*len(times)/sum(times),
                    one_percent_low_fps=1000*n/sum(times[-n:]),
                    lowest_frame_fps=1000/times[-1], worst_frame_ms=times[-1],
                    over_ms={str(t):sum(ms>t for ms in times) for t in (33.333333,50,100,250,500,1000)},
                    p95_ms=times[min(len(times)-1,math.ceil(.95*len(times))-1)],
                    p99_ms=times[min(len(times)-1,math.ceil(.99*len(times))-1)])

    groups = []
    current = []
    for row in slow_rows:
        if row['frame_ms'] <= 100:
            continue
        if current and row['elapsed_ms'] - current[-1]['elapsed_ms'] > 1000:
            groups.append(current)
            current = []
        current.append(row)
    if current:
        groups.append(current)
    clusters = []
    for group in groups:
        worst = max(group, key=lambda r:r['frame_ms'])
        clusters.append(dict(start_seconds=(group[0]['elapsed_ms']-group[0]['frame_ms'])/1000,
                             end_seconds=group[-1]['elapsed_ms']/1000, slow_frames=len(group),
                             phases=sorted(set(r['phase'] for r in group)),
                             associated_flags=dict(Counter(c for r in group for c in r['flags'].split(';'))),
                             worst=worst))
    phase_summaries = []
    for p in phases:
        selected = [r for r in rows if r['elapsed_ms']-r['frame_ms'] >= p['start']*1000 and r['elapsed_ms'] <= p['end']*1000]
        if not selected:
            continue
        summary = dict(p, **stats(selected))
        summary['over_100ms_flags'] = dict(Counter(c for r in selected if r['frame_ms']>100 for c in (flags(r) or ['unattributed_by_threshold'])))
        phase_summaries.append(summary)
    log = (run / 'engine.log').read_text(errors='replace')
    log_facts = [line for line in log.splitlines() if any(s in line for s in (
        'title pipelines to start early', 'host pipeline library loaded', 'pipeline workers workers=',
        'host pipeline wait budget per frame', 'pipeline library saved', ' ERROR '))]
    result = dict(run=meta, stop=stop, validated_contiguous_frames=len(rows),
        frame_epoch_utc_estimate=utc(epoch) if epoch is not None else None,
        anchor_range_seconds=max(anchors)-min(anchors) if anchors else None,
        route_alignment_available=epoch is not None,
        method='All present intervals are validated. CSV includes every interval >50 ms; thresholds are strict > comparisons. Clusters group >100 ms intervals whose consecutive end times are <=1 second apart. Counter flags mean >=max(25 ms,40% of frame duration), may overlap/cross boundaries, and are not exclusive causes or complete attribution. Nearest route observations describe intended inputs or observed state, not exact video of each frame. RAM is a nearest 2-second process sample, not an instantaneous allocation trace. Whole-run FPS includes menus and is not gameplay performance.',
        source_sha256={p.name:hashlib.sha256(p.read_bytes()).hexdigest() for p in
                       (run/'frames.csv',run/'process.csv',route_path,phases_path) if p.exists()},
        whole_run=stats(rows), phases=phase_summaries,
        all_over_100ms_flags=dict(Counter(c for r in rows if r['frame_ms']>100 for c in (flags(r) or ['unattributed_by_threshold']))),
        worst_20_frames=sorted(slow_rows,key=lambda r:r['frame_ms'],reverse=True)[:20],
        clusters=clusters, log_facts=log_facts,
        error_lines=sum(' ERROR ' in line for line in log.splitlines()),
        csv=slow_path.name)
    assert sum(c['slow_frames'] for c in clusters) == result['whole_run']['over_ms']['100']
    assert len(slow_rows) == result['whole_run']['over_ms']['50']
    if epoch is None:
        result['method'] += ' No route anchors were supplied: UTC, observations and per-frame RAM fields are blank; no launch-time alignment was substituted.'
    (run/'frame-drop-audit.json').write_text(json.dumps(result,indent=2),encoding='utf-8')
    lines = [run.name, result['method'], '',f"Validated {len(rows)} frames; {len(slow_rows)} over 50 ms; {len(clusters)} clusters of >100 ms frames.",
             'Whole-run thresholds: '+json.dumps(result['whole_run']['over_ms']),
             'Associated flags (>100 ms; overlapping): '+json.dumps(result['all_over_100ms_flags']), '',
             'All >100 ms clusters: start/end seconds | number | worst ms | phase | associated flags']
    for c in clusters:
        lines.append(f"{c['start_seconds']:.3f}-{c['end_seconds']:.3f} | {c['slow_frames']} | {c['worst']['frame_ms']:.3f} | {'; '.join(c['phases'])} | {c['associated_flags']}")
    lines += ['', 'Full per-frame evidence: all-slow-frames.csv', 'Source SHA256: '+json.dumps(result['source_sha256'])]
    (run/'frame-drop-audit.txt').write_text('\n'.join(lines)+'\n',encoding='utf-8')
    print(json.dumps({k:result[k] for k in ('validated_contiguous_frames','whole_run','all_over_100ms_flags','error_lines')},indent=2))
    print(f"Wrote {slow_path}, frame-drop-audit.json, frame-drop-audit.txt")


if __name__ == '__main__':
    main()
