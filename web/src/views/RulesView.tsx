import { useEffect, useState, type FormEvent } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowDown, ArrowUp, FlaskConical, Plus, Trash2 } from "lucide-react";
import { api } from "../api/client";
import type {
  QueueRule,
  QueueRuleActionKind,
  RuleEvaluation,
} from "../api/types";
import { Button, Card, Input, SectionHeader, Select } from "../components/ui/primitives";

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
          <label className="text-[11px] font-semibold uppercase tracking-wider text-ink-muted">
            Profile
          </label>
          <Select
            value={selectedProfile}
            onChange={(e) => {
              setSelectedProfile(e.target.value);
              setPreviewResults(null);
            }}
          >
            {profiles.length === 0 && <option value="">No profiles configured</option>}
            {profiles.map((p) => (
              <option key={p.id} value={p.id}>
                {p.name}
              </option>
            ))}
          </Select>
        </div>

        <div className="flex items-center gap-2">
          <Button
            variant="secondary"
            disabled={!selectedProfile || previewMut.isPending}
            onClick={() => previewMut.mutate()}
          >
            <FlaskConical className="h-4 w-4 text-accent-bright" />
            {previewMut.isPending ? "Testing..." : "Test Rules (Preview)"}
          </Button>
          <Button
            variant="primary"
            disabled={!selectedProfile}
            onClick={() => setShowForm((v) => !v)}
          >
            <Plus className="h-4 w-4" /> New Rule
          </Button>
        </div>
      </div>

      {error && (
        <div className="rounded-md border border-err/40 bg-err/12 px-3.5 py-2 text-xs text-err-ink">
          {error}
        </div>
      )}

      {showForm && (
        <Card className="p-5">
          <form onSubmit={handleSubmit} className="space-y-4">
            <h3 className="text-sm font-semibold text-ink">Create Auto-Queue Rule</h3>
            <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
              <div>
                <label className="mb-1 block text-xs text-ink-muted">Rule Name</label>
                <Input
                  required
                  placeholder="e.g. Auto-queue Sonarr 1080p"
                  value={form.name}
                  onChange={(e) => setForm({ ...form, name: e.target.value })}
                />
              </div>
              <div>
                <label className="mb-1 block text-xs text-ink-muted">Action</label>
                <Select
                  className="w-full"
                  value={form.action}
                  onChange={(e) =>
                    setForm({ ...form, action: e.target.value as QueueRuleActionKind })
                  }
                >
                  <option value="auto_queue">Auto Queue</option>
                  <option value="ignore">Ignore</option>
                  <option value="manual">Manual</option>
                </Select>
              </div>
              <div>
                <label className="mb-1 block text-xs text-ink-muted">Priority</label>
                <Input
                  type="number"
                  value={form.priority}
                  onChange={(e) => setForm({ ...form, priority: Number(e.target.value) })}
                />
              </div>

              <div>
                <label className="mb-1 block text-xs text-ink-muted">Name Glob</label>
                <Input
                  placeholder="*1080p*"
                  className="font-mono"
                  value={form.name_glob}
                  onChange={(e) => setForm({ ...form, name_glob: e.target.value })}
                />
              </div>
              <div>
                <label className="mb-1 block text-xs text-ink-muted">Name Regex</label>
                <Input
                  placeholder="(?i)S\d{2}E\d{2}"
                  className="font-mono"
                  value={form.name_regex}
                  onChange={(e) => setForm({ ...form, name_regex: e.target.value })}
                />
              </div>
              <div>
                <label className="mb-1 block text-xs text-ink-muted">Path Glob</label>
                <Input
                  placeholder="downloads/tv/*"
                  className="font-mono"
                  value={form.path_glob}
                  onChange={(e) => setForm({ ...form, path_glob: e.target.value })}
                />
              </div>

              <div>
                <label className="mb-1 block text-xs text-ink-muted">
                  Source Category (glob)
                </label>
                <Input
                  placeholder="sonarr*"
                  className="font-mono"
                  value={form.source_category}
                  onChange={(e) => setForm({ ...form, source_category: e.target.value })}
                />
              </div>
              <div>
                <label className="mb-1 block text-xs text-ink-muted">
                  Required Tags (comma-separated)
                </label>
                <Input
                  placeholder="verified, 4k"
                  className="font-mono"
                  value={form.required_tags}
                  onChange={(e) => setForm({ ...form, required_tags: e.target.value })}
                />
              </div>
              <div>
                <label className="mb-1 block text-xs text-ink-muted">
                  Excluded Tags (comma-separated)
                </label>
                <Input
                  placeholder="interseed-synced"
                  className="font-mono"
                  value={form.excluded_tags}
                  onChange={(e) => setForm({ ...form, excluded_tags: e.target.value })}
                />
              </div>

              <div>
                <label className="mb-1 block text-xs text-ink-muted">Min Size (MiB)</label>
                <Input
                  type="number"
                  min={0}
                  value={form.min_size_mb}
                  onChange={(e) => setForm({ ...form, min_size_mb: e.target.value })}
                />
              </div>
              <div>
                <label className="mb-1 block text-xs text-ink-muted">Max Size (MiB)</label>
                <Input
                  type="number"
                  min={0}
                  value={form.max_size_mb}
                  onChange={(e) => setForm({ ...form, max_size_mb: e.target.value })}
                />
              </div>
              <div>
                <label className="mb-1 block text-xs text-ink-muted">
                  Destination Override (optional)
                </label>
                <Input
                  placeholder="/mnt/media/tv"
                  className="font-mono"
                  value={form.destination_override}
                  onChange={(e) =>
                    setForm({ ...form, destination_override: e.target.value })
                  }
                />
              </div>
            </div>

            <div className="flex justify-end gap-2">
              <Button type="button" variant="subtle" onClick={() => setShowForm(false)}>
                Cancel
              </Button>
              <Button type="submit" variant="primary" disabled={createMut.isPending}>
                Save Rule
              </Button>
            </div>
          </form>
        </Card>
      )}

      <div className="grid grid-cols-1 gap-6 lg:grid-cols-2">
        <section className="space-y-3">
          <SectionHeader title="Ordered Rules (First Match Wins)" />
          {rules.length === 0 ? (
            <div className="rounded-lg border border-dashed border-border-strong bg-surface/50 p-8 text-center text-sm text-ink-muted">
              No rules defined for this profile yet.
            </div>
          ) : (
            <div className="space-y-2">
              {rules.map((rule, idx) => (
                <Card
                  key={rule.id}
                  className={`p-3.5 transition ${rule.enabled ? "" : "opacity-55"}`}
                >
                  <div className="flex items-start justify-between gap-2">
                    <div className="min-w-0">
                      <div className="flex items-center gap-2">
                        <span className="font-mono text-xs text-ink-dim">
                          #{idx + 1}
                        </span>
                        <span className="font-medium text-ink">{rule.name}</span>
                        <span
                          className={`rounded border px-1.5 py-0.5 text-[10px] font-semibold uppercase ${
                            rule.action === "auto_queue"
                              ? "border-ok/40 bg-ok/12 text-ok-ink"
                              : rule.action === "ignore"
                              ? "border-border-subtle bg-canvas text-ink-dim"
                              : "border-border-strong bg-elevated text-ink-muted"
                          }`}
                        >
                          {rule.action.replace("_", " ")}
                          {rule.action === "auto_queue" && rule.priority !== 0
                            ? ` (P${rule.priority})`
                            : ""}
                        </span>
                      </div>
                      <div className="mt-1.5 flex flex-wrap gap-1.5 text-[11px] font-mono text-ink-muted">
                        {rule.matcher.name_glob && (
                          <span className="rounded bg-elevated px-1.5 py-0.5">
                            name:{rule.matcher.name_glob}
                          </span>
                        )}
                        {rule.matcher.name_regex && (
                          <span className="rounded bg-elevated px-1.5 py-0.5">
                            regex:/{rule.matcher.name_regex}/
                          </span>
                        )}
                        {rule.matcher.path_glob && (
                          <span className="rounded bg-elevated px-1.5 py-0.5">
                            path:{rule.matcher.path_glob}
                          </span>
                        )}
                        {rule.matcher.source_category && (
                          <span className="rounded bg-elevated px-1.5 py-0.5">
                            cat:{rule.matcher.source_category}
                          </span>
                        )}
                        {rule.matcher.required_tags.length > 0 && (
                          <span className="rounded bg-elevated px-1.5 py-0.5">
                            +tags:{rule.matcher.required_tags.join(",")}
                          </span>
                        )}
                        {rule.matcher.excluded_tags.length > 0 && (
                          <span className="rounded bg-elevated px-1.5 py-0.5">
                            -tags:{rule.matcher.excluded_tags.join(",")}
                          </span>
                        )}
                      </div>
                    </div>

                    <div className="flex items-center gap-1">
                      <button
                        disabled={idx === 0}
                        onClick={() => handleMove(idx, -1)}
                        className="rounded p-1 text-ink-muted hover:bg-elevated hover:text-ink disabled:opacity-30"
                        title="Move Up"
                      >
                        <ArrowUp className="h-4 w-4" />
                      </button>
                      <button
                        disabled={idx === rules.length - 1}
                        onClick={() => handleMove(idx, 1)}
                        className="rounded p-1 text-ink-muted hover:bg-elevated hover:text-ink disabled:opacity-30"
                        title="Move Down"
                      >
                        <ArrowDown className="h-4 w-4" />
                      </button>
                      <Button
                        variant="subtle"
                        size="sm"
                        onClick={() => toggleMut.mutate(rule)}
                      >
                        {rule.enabled ? "Disable" : "Enable"}
                      </Button>
                      <button
                        onClick={() => deleteMut.mutate(rule.id)}
                        className="rounded p-1 text-err-ink hover:bg-err/15"
                        title="Delete Rule"
                      >
                        <Trash2 className="h-4 w-4" />
                      </button>
                    </div>
                  </div>
                </Card>
              ))}
            </div>
          )}
        </section>

        <section className="space-y-3">
          <SectionHeader title="Live Rule Tester / Preview" />
          {previewResults === null ? (
            <div className="rounded-lg border border-dashed border-border-strong bg-surface/50 p-8 text-center text-sm text-ink-muted">
              Click <span className="text-accent-bright">Test Rules (Preview)</span> to
              dry-run these rules against all discovered items for this profile.
            </div>
          ) : previewResults.length === 0 ? (
            <Card className="p-6 text-center text-sm text-ink-muted">
              No discovered items found for this profile yet. Run a Scan in Remote
              Explorer first.
            </Card>
          ) : (
            <Card className="overflow-hidden divide-y divide-border-subtle">
              {previewResults.map((ev) => (
                <div
                  key={ev.external_id}
                  className="flex items-center justify-between gap-3 px-4 py-2.5 text-xs hover:bg-elevated/40"
                >
                  <div className="min-w-0">
                    <div className="truncate font-medium text-ink">{ev.item_name}</div>
                    <div className="text-ink-muted">
                      {ev.used_default
                        ? "Default fallback"
                        : `Matched: ${ev.matched_rule_name}`}
                    </div>
                  </div>
                  <span
                    className={`shrink-0 rounded border px-2 py-0.5 text-[10px] font-semibold uppercase ${
                      ev.action.kind === "auto_queue"
                        ? "border-ok/40 bg-ok/12 text-ok-ink"
                        : ev.action.kind === "ignore"
                        ? "border-border-subtle bg-canvas text-ink-dim"
                        : "border-border-strong bg-elevated text-ink-muted"
                    }`}
                  >
                    {ev.action.kind.replace("_", " ")}
                  </span>
                </div>
              ))}
            </Card>
          )}
        </section>
      </div>
    </div>
  );
}
