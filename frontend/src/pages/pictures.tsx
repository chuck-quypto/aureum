import {
  Area, AreaChart, Bar, BarChart, CartesianGrid, Cell, Legend, Line, LineChart, ReferenceLine, ResponsiveContainer, Sankey, Tooltip, XAxis, YAxis,
} from "recharts";
import { api } from "../api";
import type { LumpyBill, MoneyFlow, NetWorthPoint } from "../api";
import { addMonths, formatUsd, isNegative, negate, toNumber } from "../money";
import { ErrorText, Panel, SERIES, chartTooltip, useData } from "../ui";

const AXIS = "#94a3b8";
const GRID = "#334155";
const k = (v: number) => Math.abs(v) >= 10000 || v === 0
  ? `$${Math.round(v / 1000).toLocaleString()}k`
  : `$${(v / 1000).toFixed(1).replace(/\.0$/, "")}k`;
/** Legend text stays in text ink; the swatch carries the series color. */
const legendText = (v: unknown) => <span style={{ color: "#cbd5e1" }}>{String(v)}</span>;

function Swatches({ items }: { items: { label: string; color: string }[] }) {
  return (
    <div className="mt-2 flex flex-wrap justify-center gap-x-4 gap-y-1 text-xs text-slate-300">
      {items.map(i => <span key={i.label} className="flex items-center gap-1.5"><span className="inline-block h-2.5 w-2.5 rounded-sm" style={{ background: i.color }} />{i.label}</span>)}
    </div>
  );
}
const usd = (v: unknown) => formatUsd(Number(v).toFixed(2));

function Question({ title, answer, children }: { title: string; answer?: string; children: React.ReactNode }) {
  return (
    <Panel title={title}>
      {answer && <p className="-mt-1 mb-3 text-sm text-slate-300">{answer}</p>}
      {children}
    </Panel>
  );
}

/** 1. Does recurring income cover everyday life? */
export function CoveragePicture({ month }: { month: string }) {
  const lastYear = 2040;
  const data = useData(async () => {
    const [report, outlook] = await Promise.all([api.tierReport(addMonths(month, -11), month), api.outlook(lastYear)]);
    return { report, outlook };
  }, [month]);
  if (data.error) return <Question title="Does recurring income cover everyday life?"><ErrorText>{data.error}</ErrorText></Question>;
  if (!data.data) return null;
  const { report, outlook } = data.data;
  const now = report.total.coverage_percent;
  const thisYear = Number(month.slice(0, 4));
  const rows = [
    { label: "Last 12 mo", percent: now ?? 0 },
    ...outlook.coverage.filter(c => c.year > thisYear).map(c => ({ label: String(c.year), percent: c.coverage_percent ?? 0 })),
  ];
  const lowest = outlook.coverage.filter(c => c.year > thisYear && c.coverage_percent !== null).sort((a, b) => (a.coverage_percent ?? 0) - (b.coverage_percent ?? 0))[0];
  const answer = now === null ? "No everyday spending recorded yet." :
    `${now >= 100 ? "Yes" : "Not quite"}: recurring income was ${now.toFixed(0)}% of everyday spending over the last 12 months.` +
    (lowest ? ` The lowest year ahead is ${lowest.year} at ${(lowest.coverage_percent ?? 0).toFixed(0)}%, after deferred-comp payouts end.` : "");
  return (
    <Question title="Does recurring income cover everyday life?" answer={answer}>
      <div className="h-56">
        <ResponsiveContainer width="100%" height="100%">
          <BarChart data={rows} barCategoryGap={2}>
            <CartesianGrid vertical={false} stroke={GRID} strokeDasharray="2 4" />
            <XAxis dataKey="label" stroke={AXIS} fontSize={11} interval="preserveStartEnd" />
            <YAxis stroke={AXIS} fontSize={11} width={44} tickFormatter={v => `${v}%`} />
            <Tooltip {...chartTooltip} formatter={v => [`${Number(v).toFixed(0)}%`, "Coverage"]} />
            <ReferenceLine y={100} stroke="#e2e8f0" strokeDasharray="4 3" label={{ value: "100%", fill: "#e2e8f0", fontSize: 11, position: "insideTopRight" }} />
            <Bar dataKey="percent" name="Coverage" radius={[4, 4, 0, 0]} isAnimationActive={false}>
              {rows.map((r, i) => <Cell key={r.label} fill={i === 0 ? SERIES[1] : SERIES[0]} />)}
            </Bar>
          </BarChart>
        </ResponsiveContainer>
      </div>
      <p className="mt-1 text-xs text-slate-400">Orange is what happened; blue is the plan "{outlook.plan_name}" against today's everyday spending raised for inflation.</p>
    </Question>
  );
}

function flowGraph(f: MoneyFlow) {
  const nodes: { name: string }[] = [];
  const links: { source: number; target: number; value: number; amount: string }[] = [];
  const node = (name: string) => { nodes.push({ name }); return nodes.length - 1; };
  const link = (source: number, target: number, amount: string) => {
    const value = toNumber(amount);
    if (value > 0) links.push({ source, target, value, amount });
  };
  const income = node("Money in");
  for (const s of f.sources) link(node(s.name), income, s.amount);
  if (isNegative(f.left_over)) link(node("From savings"), income, negate(f.left_over));
  const tier = (name: string, total: string, items: MoneyFlow["sources"]) => {
    if (toNumber(total) <= 0) return;
    const t = node(name);
    link(income, t, total);
    for (const c of items) link(t, node(c.name), c.amount);
  };
  tier("Everyday", f.everyday, f.everyday_categories);
  tier("Decum", f.big_ticket, f.big_ticket_categories);
  if (toNumber(f.left_over) > 0) link(income, node("Left over"), f.left_over);
  return { nodes, links };
}

type FlowPayload = { name: string; value: number; depth: number };
const MIDDLE = new Set(["Money in", "Everyday", "Decum"]);

function FlowNode(props: { x: number; y: number; width: number; height: number; payload: FlowPayload; labels: Record<string, string> }) {
  const { x, y, width, height, payload } = props;
  const middle = MIDDLE.has(payload.name);
  const source = !middle && payload.depth === 0;
  const sink = !middle && !source;
  const fill = payload.name === "Decum" ? SERIES[1] : payload.name === "Everyday" ? SERIES[2] : SERIES[0];
  const label = `${payload.name} ${props.labels[payload.name] ?? k(payload.value)}`;
  return (
    <g>
      <rect x={x} y={y} width={width} height={Math.max(height, 2)} rx={2} fill={fill} />
      {source || sink ? (
        height > 9 && (
          <text x={sink ? x - 6 : x + width + 6} y={y + height / 2} dy="0.35em" textAnchor={sink ? "end" : "start"} fontSize={11} fill="#e2e8f0">{label}</text>
        )
      ) : (
        <text x={x + width / 2} y={y - 5} textAnchor="middle" fontSize={11} fill="#e2e8f0">{label}</text>
      )}
    </g>
  );
}

/** 2. Where did this month's money come from and go? */
export function FlowPicture({ month }: { month: string }) {
  const data = useData(() => api.moneyFlow(month), [month]);
  const f = data.data;
  const title = "Where did the money come from and go?";
  if (data.error) return <Question title={title}><ErrorText>{data.error}</ErrorText></Question>;
  if (!f) return null;
  const left = toNumber(f.left_over);
  const answer = `${month}: ${formatUsd(f.income)} came in, ${formatUsd(f.everyday)} went to everyday and ${formatUsd(f.big_ticket)} to Decum, ` +
    (left >= 0 ? `leaving ${formatUsd(f.left_over)}.` : `so ${formatUsd(f.left_over.replace(/^-/, ""))} came from savings.`);
  return (
    <Question title={title} answer={answer}>
      <FlowChart flow={f} />
    </Question>
  );
}

export function FlowChart({ flow: f }: { flow: MoneyFlow }) {
  const graph = flowGraph(f);
  if (graph.links.length === 0) return <p className="text-sm text-slate-400">Nothing recorded this month yet.</p>;
  return (
    <>
      <div className="h-64">
        <ResponsiveContainer width="100%" height="100%">
          <Sankey data={graph} nodePadding={14} nodeWidth={8} margin={{ left: 4, right: 4, top: 18, bottom: 8 }}
            link={{ stroke: "#475569", strokeOpacity: 0.45 }}
            node={((p: Parameters<typeof FlowNode>[0]) => <FlowNode {...p} labels={{ "Money in": formatUsd(f.income), Everyday: formatUsd(f.everyday), "Decum": formatUsd(f.big_ticket) }} />) as never}>
            <Tooltip {...chartTooltip} formatter={usd} />
          </Sankey>
        </ResponsiveContainer>
      </div>
      <details className="mt-2 text-sm">
        <summary className="cursor-pointer">Show flow amounts</summary>
        <table className="mt-2">
          <thead><tr><th scope="col">Source</th><th scope="col">Destination</th><th scope="col" className="text-right">Amount</th></tr></thead>
          <tbody>{graph.links.map(({ source, target, amount }) => (
            <tr key={`${source}-${target}`}>
              <td>{graph.nodes[source].name}</td><td>{graph.nodes[target].name}</td><td className="amount text-right">{formatUsd(amount)}</td>
            </tr>
          ))}</tbody>
        </table>
      </details>
    </>
  );
}

const TREATMENTS: [string, string][] = [
  ["cash", "Cash"], ["taxable", "Taxable"], ["traditional", "Traditional"], ["roth", "Roth"], ["hsa", "HSA"], ["other", "Other"],
];

/** 3. What do we own, by tax treatment? */
export function OwnPicture({ points }: { points: NetWorthPoint[] }) {
  const rows = points.map(p => ({ date: p.date.slice(0, 7), ...Object.fromEntries(TREATMENTS.map(([key]) => [key, toNumber(p.by_treatment?.[key] ?? "0")])) }));
  const present = TREATMENTS.filter(([key]) => rows.some(r => (r as Record<string, number | string>)[key] !== 0));
  const latest = points[points.length - 1];
  const streams = latest ? toNumber(latest.by_treatment?.income_streams ?? "0") : 0;
  const answer = latest ? `${formatUsd(latest.savings_and_investments)} in savings and investments` +
    (present.length ? `, most of it ${present.map(([key, label]) => [label, toNumber(latest.by_treatment?.[key] ?? "0")] as const).sort((a, b) => b[1] - a[1])[0][0].toLowerCase()}` : "") +
    (streams > 0 ? `. The ${formatUsd(latest.by_treatment.income_streams)} of deferred-comp payouts still to come is income, so it is left out.` : ".") : undefined;
  return (
    <Question title="What do we own, by tax treatment?" answer={answer}>
      <div className="h-56">
        <ResponsiveContainer width="100%" height="100%">
          <AreaChart data={rows}>
            <CartesianGrid vertical={false} stroke={GRID} strokeDasharray="2 4" />
            <XAxis dataKey="date" stroke={AXIS} fontSize={11} />
            <YAxis stroke={AXIS} fontSize={11} width={56} tickFormatter={k} />
            <Tooltip {...chartTooltip} formatter={usd} />
            {present.map(([key, label]) => {
              const color = SERIES[TREATMENTS.findIndex(t => t[0] === key)];
              return <Area key={key} dataKey={key} name={label} stackId="a" stroke="var(--cnd-surface)" strokeWidth={2} fill={color} fillOpacity={0.9} isAnimationActive={false} />;
            })}
          </AreaChart>
        </ResponsiveContainer>
      </div>
      <Swatches items={present.map(([key, label]) => ({ label, color: SERIES[TREATMENTS.findIndex(t => t[0] === key)] }))} />
    </Question>
  );
}

/** 4. How much tax room is left this year? */
export function TaxRoomPicture() {
  const data = useData(() => api.taxYear(), []);
  const t = data.data;
  const title = "How much tax room is left this year?";
  if (data.error) return <Question title={title}><ErrorText>{data.error}</ErrorText></Question>;
  if (!t) return null;
  const h = t.headroom;
  const rows = [
    { label: `Rest of the ${h.bracket_percent}% bracket`, value: toNumber(h.conversion_to_bracket_top) },
    ...(h.conversion_to_next_irmaa ? [{ label: "Before the next Medicare tier", value: toNumber(h.conversion_to_next_irmaa) }] : []),
    { label: "Gains taxed at 0%", value: toNumber(h.gains_at_zero) },
    ...(h.gains_to_next_irmaa ? [{ label: "Gains before the Medicare tier", value: toNumber(h.gains_to_next_irmaa) }] : []),
  ];
  const answer = `On ${t.year}'s projected income you are in the ${h.bracket_percent}% bracket with ${formatUsd(h.conversion_to_bracket_top)} of room before the next one` +
    (h.conversion_to_next_irmaa ? `, and ${formatUsd(h.conversion_to_next_irmaa)} before Medicare premiums rise.` : ".");
  return (
    <Question title={title} answer={answer}>
      <div className="h-48">
        <ResponsiveContainer width="100%" height="100%">
          <BarChart data={rows} layout="vertical" margin={{ left: 8, right: 16 }} barCategoryGap={6}>
            <CartesianGrid horizontal={false} stroke={GRID} strokeDasharray="2 4" />
            <XAxis type="number" stroke={AXIS} fontSize={11} tickFormatter={k} />
            <YAxis type="category" dataKey="label" stroke={AXIS} fontSize={11} width={170} />
            <Tooltip {...chartTooltip} formatter={v => [usd(v), "Room"]} />
            <Bar dataKey="value" name="Room" fill={SERIES[0]} radius={[0, 4, 4, 0]} isAnimationActive={false} />
          </BarChart>
        </ResponsiveContainer>
      </div>
      <p className="mt-1 text-xs text-slate-400">From the {t.year} options tab under Taxes: income so far plus what is expected by 31 December.</p>
    </Question>
  );
}

/** 5. Are lumpy bills funded? */
export function LumpyPicture() {
  const data = useData(() => api.lumpyBills(), []);
  const title = "Are the bills that come a few times a year funded?";
  if (data.error) return <Question title={title}><ErrorText>{data.error}</ErrorText></Question>;
  if (!data.data) return null;
  const bills = data.data;
  const covered = bills.filter(b => b.set_aside);
  // One bar pair per set-aside: bills in one category share it.
  // Keyed by category, as the reserve is; two set-asides can share a name.
  const asides = [...new Map(covered.map(b => [b.category_id, b])).values()];
  const label = (b: LumpyBill) => asides.filter(o => o.set_aside === b.set_aside).length > 1 ? `${b.set_aside} (${b.category})` : b.set_aside as string;
  const rows = asides.map(b => ({ name: label(b), "Set aside now": Math.max(0, toNumber(b.reserve ?? "0")), "Next bills": toNumber(b.reserve_needed ?? "0") }));
  const short = asides.filter(b => b.funded === false);
  const answer = bills.length === 0 ? "No bills that come a few times a year found yet." :
    `${covered.length} of ${bills.length} bills have a set-aside` + (covered.length ? `; ${short.length === 0 ? "all are fully funded" : `${short.length} of ${asides.length} set-asides still building toward the next bills`}.` : ". Add them under Budgets, Virtual transactions.");
  return (
    <Question title={title} answer={answer}>
      {rows.length > 0 && (
        <div className="h-48">
          <ResponsiveContainer width="100%" height="100%">
            <BarChart data={rows} barGap={2} barCategoryGap={10}>
              <CartesianGrid vertical={false} stroke={GRID} strokeDasharray="2 4" />
              <XAxis dataKey="name" stroke={AXIS} fontSize={11} />
              <YAxis stroke={AXIS} fontSize={11} width={56} tickFormatter={k} />
              <Tooltip {...chartTooltip} formatter={usd} />
              <Legend wrapperStyle={{ fontSize: 12 }} formatter={legendText} />
              <Bar dataKey="Set aside now" fill={SERIES[0]} radius={[4, 4, 0, 0]} isAnimationActive={false} />
              <Bar dataKey="Next bills" fill={SERIES[1]} radius={[4, 4, 0, 0]} isAnimationActive={false} />
            </BarChart>
          </ResponsiveContainer>
        </div>
      )}
    </Question>
  );
}

/** 6. Is spending on plan? */
export function PlanPicture() {
  const data = useData(() => api.outlook(2040), []);
  const title = "Is spending on plan this year?";
  if (data.error) return <Question title={title}><ErrorText>{data.error}</ErrorText></Question>;
  const o = data.data;
  if (!o) return null;
  const rows = o.spending.map(s => ({ month: s.month.slice(5), Spent: toNumber(s.actual), Plan: toNumber(s.plan) }));
  const last = o.spending[o.spending.length - 1];
  const over = !isNegative(o.variance) && o.variance !== "0.00";
  const answer = !last ? undefined :
    `${formatUsd(last.actual)} spent so far against ${formatUsd(last.plan)} in the plan "${o.plan_name}": ` +
    (over ? `${formatUsd(o.variance)} over, Decum included.` : `${formatUsd(o.variance.replace(/^-/, ""))} under.`);
  return (
    <Question title={title} answer={answer}>
      <div className="h-48">
        <ResponsiveContainer width="100%" height="100%">
          <LineChart data={rows}>
            <CartesianGrid vertical={false} stroke={GRID} strokeDasharray="2 4" />
            <XAxis dataKey="month" stroke={AXIS} fontSize={11} />
            <YAxis stroke={AXIS} fontSize={11} width={56} tickFormatter={k} />
            <Tooltip {...chartTooltip} formatter={usd} />
            <Legend wrapperStyle={{ fontSize: 12 }} formatter={legendText} />
            <Line dataKey="Plan" stroke={SERIES[0]} strokeWidth={2} strokeDasharray="5 4" dot={false} isAnimationActive={false} />
            <Line dataKey="Spent" stroke={SERIES[1]} strokeWidth={2} dot={{ r: 4 }} isAnimationActive={false} />
          </LineChart>
        </ResponsiveContainer>
      </div>
    </Question>
  );
}
