
import csv, os, sys

# 用法: python benchmark/plot-results.py [CSV 文件名]
# 默认读同目录 results/ 下的首轮结果；输出 chart-*.png 到 results/
import matplotlib
matplotlib.use('Agg')
import matplotlib.pyplot as plt
from matplotlib.ticker import FuncFormatter, LogLocator

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), 'results')
# 不带参数时用首轮结果；也可以传 CSV 文件名（相对 results/）
CSV = os.path.join(OUT, sys.argv[1] if len(sys.argv) > 1 else 'euler-sieve-2026-11-25-131641.csv')
rows = []
with open(CSV, encoding='utf-8-sig') as f:
    for r in csv.DictReader(f):
        rows.append(r)
ok = [r for r in rows if r['状态'] == 'OK']

ORDER = ['interp-debug','interp-release','c-O0','c-O2','llvm-opt0','llvm-opt2','cpp-O0','cpp-O2']
LABEL = {
 'interp-debug':'Interpreter (debug)',
 'interp-release':'Interpreter (release)',
 'c-O0':'C backend, -O0',
 'c-O2':'C backend, -O2',
 'llvm-opt0':'LLVM backend, --opt=0',
 'llvm-opt2':'LLVM backend, --opt=2',
 'cpp-O0':'C++ hand-written, -O0',
 'cpp-O2':'C++ hand-written, -O2',
}
COLOR = {
 'interp-debug':'#c0392b','interp-release':'#e67e22',
 'c-O0':'#2980b9','c-O2':'#1f4e79',
 'llvm-opt0':'#27ae60','llvm-opt2':'#145a32',
 'cpp-O0':'#8e44ad','cpp-O2':'#4a235a',
}
MARK = {'interp-debug':'o','interp-release':'s','c-O0':'^','c-O2':'^',
        'llvm-opt0':'D','llvm-opt2':'D','cpp-O0':'v','cpp-O2':'v'}

def series(v, col):
    pts = []
    for r in ok:
        if r['变体'] == v:
            pts.append((int(r['n']), float(r[col])))
    return sorted(pts)

def ms_fmt(x, pos):
    if x >= 1e6: return f'{x/1e3:.0f}s'
    if x >= 1e3: return f'{x/1e3:.0f}s' if x >= 1e6 else f'{x/1000:.1f}s'
    if x >= 1: return f'{x:.0f}ms'
    return f'{x*1000:.0f}us'

plt.rcParams.update({'font.size': 11, 'axes.grid': True, 'grid.alpha': 0.3,
                     'figure.dpi': 130, 'savefig.bbox': 'tight'})

# ---------- 图 1：净耗时（对数） ----------
fig, ax = plt.subplots(figsize=(9, 5.6))
for v in ORDER:
    pts = series(v, '中位净耗时ns')
    if not pts: continue
    xs = [p[0] for p in pts]; ys = [p[1]/1e6 for p in pts]
    ax.plot(xs, ys, marker=MARK[v], color=COLOR[v], label=LABEL[v], lw=1.8, ms=6)
ax.set_xscale('log'); ax.set_yscale('log')
ax.set_xlabel('n (sieve upper bound, log scale)')
ax.set_ylabel('net sieve time (ms, log scale)')
ax.set_title('Euler sieve — net algorithm time (self-calibrated, excludes startup)')
ax.legend(fontsize=8.5, ncol=2, loc='upper left', framealpha=0.95)
ax.yaxis.set_major_formatter(FuncFormatter(ms_fmt))
ax.set_xticks([1e3,1e4,1e5,1e6,1e7]); ax.set_xticklabels(['1e3','1e4','1e5','1e6','1e7'])
fig.savefig(os.path.join(OUT, 'chart-1-net-time.png')); plt.close(fig)

# ---------- 图 2：墙钟（含启动） ----------
fig, ax = plt.subplots(figsize=(9, 5.6))
for v in ORDER:
    pts = series(v, '中位耗时ms')
    if not pts: continue
    xs = [p[0] for p in pts]; ys = [p[1] for p in pts]
    ax.plot(xs, ys, marker=MARK[v], color=COLOR[v], label=LABEL[v], lw=1.8, ms=6)
ax.set_xscale('log'); ax.set_yscale('log')
ax.set_xlabel('n (log scale)')
ax.set_ylabel('wall clock (ms, log scale, includes startup)')
ax.set_title('Euler sieve — process wall clock (includes startup / allocation)')
ax.legend(fontsize=8.5, ncol=2, loc='upper left', framealpha=0.95)
ax.yaxis.set_major_formatter(FuncFormatter(ms_fmt))
ax.set_xticks([1e3,1e4,1e5,1e6,1e7]); ax.set_xticklabels(['1e3','1e4','1e5','1e6','1e7'])
fig.savefig(os.path.join(OUT, 'chart-2-wall-time.png')); plt.close(fig)

# ---------- 图 3：峰值内存 ----------
fig, ax = plt.subplots(figsize=(9, 5.2))
for v in ORDER:
    pts = series(v, '峰值内存MB')
    if not pts: continue
    xs = [p[0] for p in pts]; ys = [p[1] for p in pts]
    ax.plot(xs, ys, marker=MARK[v], color=COLOR[v], label=LABEL[v], lw=1.8, ms=6)
ax.set_xscale('log'); ax.set_yscale('log')
ax.set_xlabel('n (log scale)')
ax.set_ylabel('peak working set (MB, log scale)')
ax.set_title('Euler sieve — peak resident memory')
ax.legend(fontsize=8.5, ncol=2, loc='upper left', framealpha=0.95)
ax.set_xticks([1e3,1e4,1e5,1e6,1e7]); ax.set_xticklabels(['1e3','1e4','1e5','1e6','1e7'])
fig.savefig(os.path.join(OUT, 'chart-3-peak-memory.png')); plt.close(fig)

# ---------- 图 4：O0 vs O2 分组柱状 ----------
pairs = [('c-O0','c-O2','C backend'),('llvm-opt0','llvm-opt2','LLVM backend'),('cpp-O0','cpp-O2','C++ hand-written')]
scales = [1e3,1e4,1e5,1e6,1e7]
fig, axes = plt.subplots(1, 3, figsize=(13.5, 4.6), sharey=True)
w = 0.36
for ax, (a, b, title) in zip(axes, pairs):
    for i, s in enumerate(scales):
        for j, v in enumerate((a, b)):
            d = dict(series(v, '中位净耗时ns'))
            if s in d:
                ax.bar(i + (j-0.5)*w, d[s]/1e6, width=w,
                       color=COLOR[v], label=LABEL[v] if i == 0 else None)
            else:
                ax.text(i + (j-0.5)*w, 0.02, 'n/a', rotation=90, ha='center', va='bottom', fontsize=7, color='#888')
    ax.set_yscale('log'); ax.set_xticks(range(len(scales)))
    ax.set_xticklabels(['1e3','1e4','1e5','1e6','1e7'], fontsize=9)
    ax.set_title(title, fontsize=11)
    ax.set_xlabel('n')
    ax.grid(alpha=0.25, axis='y')
axes[0].set_ylabel('net sieve time (ms, log scale)')
axes[0].yaxis.set_major_formatter(FuncFormatter(ms_fmt))
h, l = axes[0].get_legend_handles_labels()
fig.legend(h, l, loc='lower center', ncol=3, fontsize=9, framealpha=0.95, bbox_to_anchor=(0.5, -0.06))
fig.suptitle('Unoptimized vs -O2 (LLVM --opt=0 overflows the stack at n>=1e6)', fontsize=12)
fig.savefig(os.path.join(OUT, 'chart-4-o0-vs-o2.png')); plt.close(fig)

# ---------- 图 5：相对 c-O2 的耗时倍数 ----------
base = dict(series('c-O2', '中位净耗时ns'))
fig, ax = plt.subplots(figsize=(9, 5.2))
for v in ['interp-release','interp-debug','llvm-opt2','cpp-O2']:
    pts = series(v, '中位净耗时ns')
    xs=[p[0] for p in pts if p[0] in base]; ys=[p[1]/base[p[0]] for p in pts if p[0] in base]
    ax.plot(xs, ys, marker=MARK[v], color=COLOR[v], label=LABEL[v], lw=1.8, ms=6)
ax.axhline(1.0, color='#555', ls='--', lw=1)
ax.set_xscale('log'); ax.set_yscale('log')
ax.set_xlabel('n (log scale)')
ax.set_ylabel('slowdown vs C backend -O2 (x, log scale)')
ax.set_title('How much slower than optimized C backend (1.0 = parity)')
ax.legend(fontsize=9, framealpha=0.95)
ax.set_xticks([1e3,1e4,1e5,1e6,1e7]); ax.set_xticklabels(['1e3','1e4','1e5','1e6','1e7'])
ax.yaxis.set_major_formatter(FuncFormatter(lambda x, p: f'{x:.0f}x' if x>=1 else f'{x:.2f}x'))
fig.savefig(os.path.join(OUT, 'chart-5-relative-to-c-o2.png')); plt.close(fig)

print('charts written:', [f for f in os.listdir(OUT) if f.startswith('chart-')])