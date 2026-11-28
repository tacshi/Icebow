"""Prints a report from the probe, a few lines per step."""
import json, sys
for path in sys.argv[1:]:
    print('=====', path)
    try:
        r = json.load(open(path))
    except Exception as why:
        print('  no report:', why); continue
    for k, v in r.items():
        if not isinstance(v, dict) or 'turn_ms' not in v:
            print(k, '=', json.dumps(v)); continue
        print('##', k, '| turn_ms', v['turn_ms'], '| stop', v.get('stop'), '| failed', v.get('failed'))
        print('  tool_calls:', json.dumps(v.get('tool_calls', v.get('seen', {}).get('tool_calls'))))
        print('  permissions:', json.dumps(v.get('permissions', v.get('seen', {}).get('permissions'))))
        for run in v.get('ran_in_mayfly_terminal', []):
            print('  ran:', json.dumps({x: run[x] for x in ('command', 'exit_code', 'signal', 'timed_out', 'ms', 'first_output_ms', 'seen_at_ms', 'person_typed')}))
            print('    output:', repr(run['output'][:200]))
        for x in ('agent_reported_at_ms', 'lines_txt', 'file_made', 'calc_py', 'server_left_running'):
            if x in v: print(' ', x, '=', json.dumps(v[x]))
        print('  said:', repr(v.get('said')))
