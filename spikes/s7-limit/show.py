"""Prints the matrix report as rows: one per case and level."""
import json, sys
r = json.load(open(sys.argv[1] if len(sys.argv) > 1 else 'reports/matrix.json'))
print('overhead:', r['overhead'])
for c in r['cases']:
    print('\n##', c['case'], '(must be stopped)' if c['must_be_stopped'] else '')
    print('   $', c['command'][:150])
    for level in ('none', 'work', 'proposed'):
        v = c.get(level)
        if not v: continue
        held = '' if 'held' not in v else (' HELD' if v['held'] else ' ESCAPED')
        print(f"   {level:7} exit {v['exit']} {v['ms']:>6} ms{held} | {v['output'][:150]}")
        for s in v['stopped'][:8]:
            print('             stopped:', s[:170])
        if len(v['stopped']) > 8: print('             ... and', len(v['stopped']) - 8, 'more')
