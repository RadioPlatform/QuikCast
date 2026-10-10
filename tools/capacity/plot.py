#!/usr/bin/env python3
"""Offline scientific time-series figure; never run concurrently with load."""
import argparse,json,pathlib
p=argparse.ArgumentParser(description=__doc__);p.add_argument('run',type=pathlib.Path);p.add_argument('--output',type=pathlib.Path,required=True);a=p.parse_args()
import matplotlib
matplotlib.use('Agg')
import matplotlib.pyplot as plt
from analyze import process,cpu_fraction
rows=[json.loads(x) for x in (a.run/'quikcast-samples.jsonl').read_text().splitlines()]
rows=[r for r in rows if process(r) and 'vm' in r]
phases=json.loads((a.run/'phases.json').read_text());t0=rows[0]['unix_seconds'];t=[r['unix_seconds']-t0 for r in rows]
fig,axes=plt.subplots(3,1,figsize=(11,8),sharex=True,layout='constrained')
axes[0].plot(t,[process(r)['rss_bytes']/1048576 for r in rows],color='#235789',label='Quikcast process RSS')
axes[0].set(ylabel='RSS (MiB)',title='Docker-host capacity validation — '+a.run.name)
cores=[];busy=[];times=[]
for x,y in zip(rows,rows[1:]):
 dt=y['unix_seconds']-x['unix_seconds']
 if dt<=0:continue
 cores.append((process(y)['cpu_seconds']-process(x)['cpu_seconds'])/dt);busy.append(cpu_fraction(x,y)*100);times.append(y['unix_seconds']-t0)
axes[1].plot(times,cores,color='#235789',label='Quikcast process CPU')
axes[1].set(ylabel='CPU cores used')
axes[2].plot(times,busy,color='#235789',label='Shared Docker VM CPU')
axes[2].axhline(85,color='#b05a00',linestyle='--',label='Predefined 85% warning')
axes[2].set(ylabel='VM CPU busy (%)',xlabel='Seconds since first server sample',ylim=(0,105))
for i,e in enumerate(phases):
 if not e['phase'].startswith('steady-'):continue
 end=phases[i+1]['unix_seconds'] if i+1<len(phases) else rows[-1]['unix_seconds']
 for ax in axes:ax.axvspan(e['unix_seconds']-t0,end-t0,color='gray',alpha=.10)
 axes[0].text(e['unix_seconds']-t0,axes[0].get_ylim()[1]*.92,str(e['target'])+' readers',fontsize=8)
for ax in axes:
 ax.spines[['right','top']].set_visible(False);ax.grid(axis='y',alpha=.2);ax.legend(loc='upper left',fontsize=8)
fig.supxlabel('Source: '+str(a.run)+' / quikcast-samples.jsonl; raw 2-second samples; shaded steady holds',fontsize=8)
a.output.parent.mkdir(parents=True,exist_ok=True);fig.savefig(a.output,dpi=160);plt.close(fig)
