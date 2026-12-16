import { useEffect, useState, type FormEvent } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowDown,
  ArrowUp,
  FlaskConical,
  Plus,
  Trash2,
} from "lucide-react";
import { api } from "../api/client";
import type {
  QueueRule,
  QueueRuleActionKind,
  RuleEvaluation,
} from "../api/types";

interface RuleFormState {
  name: string;
  action: QueueRuleActionKind;
  priority: number;
  name_glob: string;
  name_regex: string;
  path_glob: string;
  source_category: string;
  required_tags: string;
  excluded_tags: string;
  min_size_mb: string;
  max_size_mb: string;
  destination_override: string;
  enabled: boolean;
}

const EMPTY_FORM: RuleFormState = {
  name: "",
  action: "auto_queue",
  priority: 0,
  name_glob: "",
  name_regex: "",
  path_glob: "",
  source_category: "",
  required_tags: "",
  excluded_tags: "",
  min_size_mb: "",
  max_size_mb: "",
  destination_override: "",
  enabled: true,
};

export function RulesView() {
  const qc = useQueryClient();
  const [selectedProfile, setSelectedProfile] = useState<string>("");
  const [form, setForm] = useState<RuleFormState>(EMPTY_FORM);
  const [showForm, setShowForm] = useState(false);
  const [previewResults, setPreviewResults] = useState<RuleEvaluation[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  const { data: profiles = [] } = useQuery({
    queryKey: ["profiles"],
    queryFn: api.getProfiles,
  });

  useEffect(() => {
    if (!selectedProfile && profiles.length > 0) {
      setSelectedProfile(profiles[0].id);
    }
  }, [profiles, selectedProfile]);

  const { data: rules = [] } = useQuery({
    queryKey: ["rules", selectedProfile],
    queryFn: () => api.getRules(selectedProfile),
    enabled: Boolean(selectedProfile),
  });

  const invalidate = () => {
    qc.invalidateQueries({ queryKey: ["rules", selectedProfile] });
    setError(null);
  };

  const createMut = useMutation({
    mutationFn: (payload: Record<string, unknown>) =>
      api.createRule(selectedProfile, payload),
    onSuccess: () => {
      invalidate();
      setForm(EMPTY_FORM);
      setShowForm(false);
    },
    onError: (err: Error) => setError(err.message),
  });

  const toggleMut = useMutation({
    mutationFn: (rule: QueueRule) =>
      api.updateRule(selectedProfile, rule.id, {
        name: rule.name,
        position: rule.position,
        matcher: rule.matcher,
        action: rule.action,
        priority: rule.priority,
        destination_override: rule.destination_override,
        auto_extract: rule.auto_extract,
        enabled: !rule.enabled,
      }),
    onSuccess: invalidate,
  });

  const deleteMut = useMutation({
    mutationFn: (ruleId: string) => api.deleteRule(selectedProfile, ruleId),
    onSuccess: invalidate,
  });

  const reorderMut = useMutation({
    mutationFn: (ids: string[]) => api.reorderRules(selectedProfile, ids),
    onSuccess: invalidate,
  });

  const previewMut = useMutation({
    mutationFn: () => api.previewRules(selectedProfile),
    onSuccess: (res) => setPreviewResults(res),
    onError: (err: Error) => setError(err.message),
  });

  function handleMove(index: number, delta: -1 | 1) {
    const target = index + delta;
    if (target < 0 || target >= rules.length) return;
    const ids = rules.map((r) => r.id);
    [ids[index], ids[target]] = [ids[target], ids[index]];
    reorderMut.mutate(ids);
  }

  function handleSubmit(e: FormEvent) {
    e.preventDefault();
    if (!form.name.trim()) {
      setError("Rule name is required.");
      return;
    }
    const splitTags = (s: string) =>
      s
        .split(",")
        .map((t) => t.trim())
        .filter(Boolean);

    const payload = {
      name: form.name.trim(),
      action: form.action,
      priority: Number(form.priority) || 0,
      destination_override: form.destination_override.trim() || null,
      enabled: form.enabled,
      matcher: {
        name_glob: form.name_glob.trim() || null,
        name_regex: form.name_regex.trim() || null,
        path_glob: form.path_glob.trim() || null,
        path_regex: null,
        source_category: form.source_category.trim() || null,
        required_tags: splitTags(form.required_tags),
        excluded_tags: splitTags(form.excluded_tags),
        min_size: form.min_size_mb
          ? Math.round(Number(form.min_size_mb) * 1024 * 1024)
          : null,
        max_size: form.max_size_mb
          ? Math.round(Number(form.max_size_mb) * 1024 * 1024)
          : null,
      },
    };
    createMut.mutate(payload);
  }

  return (
    <div className="space-y-6">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex items-center gap-3">
          <label className="text-xs font-medium uppercase tracking-wider text-slate-400">
            Profile
          </label>
          <select
            value={selectedProfile}
            onChange={(e) => {
              setSelectedProfile(e.target.value);
              setPreviewResults(null);
            }}
            className="rounded-lg border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 outline-none focus:border-sky-500"
          >
            {profiles.length === 0 && <option value="">No profiles configured</option>}
            {profiles.map((p) => (
              <option key={p.id} value={p.id}>
                {p.name}
              </option>
            ))}
          </select>
        </div>

        <div className="flex items-center gap-2">
          <button
            disabled={!selectedProfile || previewMut.isPending}
            onClick={() => previewMut.mutate()}
            className="inline-flex items-center gap-1.5 rounded-lg border border-sky-700 bg-sky-950/60 px-3 py-1.5 text-sm font-medium text-sky-300 hover:bg-sky-900/60 disabled:opacity-50"
          >
            <FlaskConical className="h-4 w-4" />
            {previewMut.isPending ? "Testing..." : "Test Rules (Preview)"}
          </button>
          <button
            disabled={!selectedProfile}
            onClick={() => setShowForm((v) => !v)}
            className="inline-flex items-center gap-1.5 rounded-lg bg-sky-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-sky-500 disabled:opacity-50"
          >
            <Plus className="h-4 w-4" /> New Rule
          </button>
        </div>
      </div>

      {error && (
        <div className="rounded-lg border border-rose-800 bg-rose-950/60 px-3 py-2 text-xs text-rose-300">
          {error}
        </div>
      )}

      {showForm && (
        <form
          onSubmit={handleSubmit}
          className="space-y-4 rounded-xl border border-slate-800 bg-slate-900/80 p-5"
        >
          <h3 className="text-sm font-semibold text-slate-100">Create Auto-Queue Rule</h3>
          <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
            <div>
              <label className="mb-1 block text-xs text-slate-400">Rule Name</label>
              <input
                type="text"
                required
                placeholder="e.g. Auto-queue Sonarr 1080p"
                value={form.name}
                onChange={(e) => setForm({ ...form, name: e.target.value })}
                className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm text-slate-100"
              />
            </div>
            <div>
              <label className="mb-1 block text-xs text-slate-400">Action</label>
              <select
                value={form.action}
                onChange={(e) =>
                  setForm({ ...form, action: e.target.value as QueueRuleActionKind })
                }
                className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm text-slate-100"
              >
                <option value="auto_queue">Auto Queue</option>
                <option value="ignore">Ignore</option>
                <option value="manual">Manual</option>
              </select>
            </div>
            <div>
              <label className="mb-1 block text-xs text-slate-400">Priority</label>
              <input
                type="number"
                value={form.priority}
                onChange={(e) => setForm({ ...form, priority: Number(e.target.value) })}
                className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm text-slate-100"
              />
            </div>

            <div>
              <label className="mb-1 block text-xs text-slate-400">Name Glob</label>
              <input
                type="text"
                placeholder="*1080p*"
                value={form.name_glob}
                onChange={(e) => setForm({ ...form, name_glob: e.target.value })}
                className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm font-mono text-slate-100"
              />
            </div>
            <div>
              <label className="mb-1 block text-xs text-slate-400">Name Regex</label>
              <input
                type="text"
                placeholder="(?i)S\d{2}E\d{2}"
                value={form.name_regex}
                onChange={(e) => setForm({ ...form, name_regex: e.target.value })}
                className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm font-mono text-slate-100"
              />
            </div>
            <div>
              <label className="mb-1 block text-xs text-slate-400">Path Glob</label>
              <input
                type="text"
                placeholder="downloads/tv/*"
                value={form.path_glob}
                onChange={(e) => setForm({ ...form, path_glob: e.target.value })}
                className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm font-mono text-slate-100"
              />
            </div>

            <div>
              <label className="mb-1 block text-xs text-slate-400">
                Source Category (glob)
              </label>
              <input
                type="text"
                placeholder="sonarr*"
                value={form.source_category}
                onChange={(e) => setForm({ ...form, source_category: e.target.value })}
                className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm font-mono text-slate-100"
              />
            </div>
            <div>
              <label className="mb-1 block text-xs text-slate-400">
                Required Tags (comma-separated)
              </label>
              <input
                type="text"
                placeholder="verified, 4k"
                value={form.required_tags}
                onChange={(e) => setForm({ ...form, required_tags: e.target.value })}
                className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm font-mono text-slate-100"
              />
            </div>
            <div>
              <label className="mb-1 block text-xs text-slate-400">
                Excluded Tags (comma-separated)
              </label>
              <input
                type="text"
                placeholder="interseed-synced"
                value={form.excluded_tags}
                onChange={(e) => setForm({ ...form, excluded_tags: e.target.value })}
                className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm font-mono text-slate-100"
              />
            </div>

            <div>
              <label className="mb-1 block text-xs text-slate-400">Min Size (MiB)</label>
              <input
                type="number"
                min={0}
                value={form.min_size_mb}
                onChange={(e) => setForm({ ...form, min_size_mb: e.target.value })}
                className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm text-slate-100"
              />
            </div>
            <div>
              <label className="mb-1 block text-xs text-slate-400">Max Size (MiB)</label>
              <input
                type="number"
                min={0}
                value={form.max_size_mb}
                onChange={(e) => setForm({ ...form, max_size_mb: e.target.value })}
                className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm text-slate-100"
              />
            </div>
            <div>
              <label className="mb-1 block text-xs text-slate-400">
                Destination Override (optional)
              </label>
              <input
                type="text"
                placeholder="/mnt/media/tv"
                value={form.destination_override}
                onChange={(e) =>
                  setForm({ ...form, destination_override: e.target.value })
                }
                className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm font-mono text-slate-100"
              />
            </div>
          </div>

          <div className="flex justify-end gap-2">
            <button
              type="button"
              onClick={() => setShowForm(false)}
              className="rounded-lg border border-slate-700 px-3 py-1.5 text-sm text-slate-300 hover:bg-slate-800"
            >
              Cancel
            </button>
            <button
              type="submit"
              disabled={createMut.isPending}
              className="rounded-lg bg-sky-600 px-4 py-1.5 text-sm font-medium text-white hover:bg-sky-500"
            >
              Save Rule
            </button>
          </div>
        </form>
      )}

      <div className="grid grid-cols-1 gap-6 lg:grid-cols-2">
        <section className="space-y-3">
          <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-300">
            Ordered Rules (First Match Wins)
          </h2>
          {rules.length === 0 ? (
            <div className="rounded-xl border border-dashed border-slate-800 bg-slate-900/40 p-8 text-center text-sm text-slate-400">
              No rules defined for this profile yet.
            </div>
          ) : (
            <div className="space-y-2">
              {rules.map((rule, idx) => (
                <div
                  key={rule.id}
                  className={`rounded-xl border p-3.5 transition ${
                    rule.enabled
                      ? "border-slate-800 bg-slate-900/70"
                      : "border-slate-800/50 bg-slate-950/50 opacity-60"
                  }`}
                >
                  <div className="flex items-start justify-between gap-2">
                    <div className="min-w-0">
                      <div className="flex items-center gap-2">
                        <span className="font-mono text-xs text-slate-500">
                          #{idx + 1}
                        </span>
                        <span className="font-medium text-slate-100">{rule.name}</span>
                        <span
                          className={`rounded px-1.5 py-0.5 text-[10px] font-semibold uppercase ${
                            rule.action === "auto_queue"
                              ? "bg-emerald-950 text-emerald-300"
                              : rule.action === "ignore"
                              ? "bg-zinc-800 text-zinc-400"
                              : "bg-slate-800 text-slate-300"
                          }`}
                        >
                          {rule.action.replace("_", " ")}
                          {rule.action === "auto_queue" && rule.priority !== 0
                            ? ` (P${rule.priority})`
                            : ""}
                        </span>
                      </div>
                      <div className="mt-1.5 flex flex-wrap gap-1.5 text-[11px] font-mono text-slate-400">
                        {rule.matcher.name_glob && (
                          <span className="rounded bg-slate-800/80 px-1.5 py-0.5">
                            name:{rule.matcher.name_glob}
                          </span>
                        )}
                        {rule.matcher.name_regex && (
                          <span className="rounded bg-slate-800/80 px-1.5 py-0.5">
                            regex:/{rule.matcher.name_regex}/
                          </span>
                        )}
                        {rule.matcher.path_glob && (
                          <span className="rounded bg-slate-800/80 px-1.5 py-0.5">
                            path:{rule.matcher.path_glob}
                          </span>
                        )}
                        {rule.matcher.source_category && (
                          <span className="rounded bg-slate-800/80 px-1.5 py-0.5">
                            cat:{rule.matcher.source_category}
                          </span>
                        )}
                        {rule.matcher.required_tags.length > 0 && (
                          <span className="rounded bg-slate-800/80 px-1.5 py-0.5">
                            +tags:{rule.matcher.required_tags.join(",")}
                          </span>
                        )}
                        {rule.matcher.excluded_tags.length > 0 && (
                          <span className="rounded bg-slate-800/80 px-1.5 py-0.5">
                            -tags:{rule.matcher.excluded_tags.join(",")}
                          </span>
                        )}
                      </div>
                    </div>

                    <div className="flex items-center gap-1">
                      <button
                        disabled={idx === 0}
                        onClick={() => handleMove(idx, -1)}
                        className="rounded p-1 text-slate-400 hover:bg-slate-800 hover:text-slate-100 disabled:opacity-30"
                        title="Move Up"
                      >
                        <ArrowUp className="h-4 w-4" />
                      </button>
                      <button
                        disabled={idx === rules.length - 1}
                        onClick={() => handleMove(idx, 1)}
                        className="rounded p-1 text-slate-400 hover:bg-slate-800 hover:text-slate-100 disabled:opacity-30"
                        title="Move Down"
                      >
                        <ArrowDown className="h-4 w-4" />
                      </button>
                      <button
                        onClick={() => toggleMut.mutate(rule)}
                        className="rounded border border-slate-700 px-2 py-0.5 text-[11px] text-slate-300 hover:bg-slate-800"
                      >
                        {rule.enabled ? "Disable" : "Enable"}
                      </button>
                      <button
                        onClick={() => deleteMut.mutate(rule.id)}
                        className="rounded p-1 text-rose-400 hover:bg-rose-950/60"
                        title="Delete Rule"
                      >
                        <Trash2 className="h-4 w-4" />
                      </button>
                    </div>
                  </div>
                </div>
              ))}
            </div>
          )}
        </section>

        <section className="space-y-3">
          <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-300">
            Live Rule Tester / Preview
          </h2>
          {previewResults === null ? (
            <div className="rounded-xl border border-dashed border-slate-800 bg-slate-900/40 p-8 text-center text-sm text-slate-400">
              Click <span className="text-sky-300">Test Rules (Preview)</span> to dry-run
              these rules against all discovered items for this profile.
            </div>
          ) : previewResults.length === 0 ? (
            <div className="rounded-xl border border-slate-800 bg-slate-900/50 p-6 text-center text-sm text-slate-400">
              No discovered items found for this profile yet. Run a Scan in Remote Explorer first.
            </div>
          ) : (
            <div className="overflow-hidden rounded-xl border border-slate-800 bg-slate-900/60 divide-y divide-slate-800/70">
              {previewResults.map((ev) => (
                <div
                  key={ev.external_id}
                  className="flex items-center justify-between gap-3 px-4 py-2.5 text-xs"
                >
                  <div className="min-w-0">
                    <div className="truncate font-medium text-slate-100">
                      {ev.item_name}
                    </div>
                    <div className="text-slate-400">
                      {ev.used_default
                        ? "Default fallback"
                        : `Matched: ${ev.matched_rule_name}`}
                    </div>
                  </div>
                  <span
                    className={`shrink-0 rounded px-2 py-0.5 font-semibold uppercase ${
                      ev.action.kind === "auto_queue"
                        ? "bg-emerald-950 text-emerald-300"
                        : ev.action.kind === "ignore"
                        ? "bg-zinc-800 text-zinc-400"
                        : "bg-slate-800 text-slate-300"
                    }`}
                  >
                    {ev.action.kind.replace("_", " ")}
                  </span>
                </div>
              ))}
            </div>
          )}
        </section>
      </div>
    </div>
  );
}
