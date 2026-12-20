import {
  Button,
  Checkbox,
  HelperText,
  Label,
  Select,
  TabItem,
  Tabs,
  Textarea,
  TextInput,
} from "flowbite-react";
import { useEffect, useMemo, useState } from "react";
import { getServerSettings, useUpsertServerSetting } from "~/hooks/queries";

type SettingDefinition =
  | {
      key: string;
      label: string;
      description: string;
      type: "boolean";
    }
  | {
      key: string;
      label: string;
      description: string;
      type: "text";
      placeholder?: string;
      sensitive?: boolean;
    }
  | {
      key: string;
      label: string;
      description: string;
      type: "textarea";
      placeholder?: string;
    }
  | {
      key: string;
      label: string;
      description: string;
      type: "select";
      options: { value: string; label: string }[];
    };

type SettingGroup = {
  id: string;
  label: string;
  settings: SettingDefinition[];
};

const SETTING_GROUPS: SettingGroup[] = [
  {
    id: "auth",
    label: "認証",
    settings: [
      {
        key: "bbs.close_new_authentication",
        label: "Close New Authentication",
        description:
          "Stop accepting new authentication. Existing users can continue posting and re-authenticating. Changes can take up to 5 minutes to apply.",
        type: "boolean",
      },
      {
        key: "user.enable_idp_linking",
        label: "Enable IdP Linking",
        description: "Enable the IdP account linking feature.",
        type: "boolean",
      },
      {
        key: "user.require_idp_linking",
        label: "Require IdP Linking",
        description:
          "Require users to link an external IdP account before posting. Only applies to auth tokens issued after enabling this setting.",
        type: "boolean",
      },
    ],
  },
  {
    id: "bbs",
    label: "BBS",
    settings: [
      {
        key: "bbs.enable_safe_mode",
        label: "Enable Safe Mode",
        description:
          "Enable safe mode thread filtering. Hides threads with unsafe content from clients that support it.",
        type: "boolean",
      },
      {
        key: "bbs.author_id_search_mode",
        label: "Author ID Search",
        description:
          "Who can search posts by author ID. Posts are not indexed while off, so turning it on covers only later posts. Registered users only is treated as off while IdP linking is disabled. Everyone (API only) keeps the search out of the web client. Server settings refresh every 5 minutes.",
        type: "select",
        options: [
          { value: "off", label: "Off" },
          { value: "registered_only", label: "Registered users only" },
          { value: "everyone", label: "Everyone" },
          { value: "everyone_hidden", label: "Everyone (API only)" },
        ],
      },
      {
        key: "bbs.author_id_search_days",
        label: "Author ID Search Days",
        description:
          "Number of JST days that can be searched, including today (default 1, max 31). The eddist-cron cleanup-response-lookup job deletes older index rows.",
        type: "text",
        placeholder: "1",
      },
    ],
  },
  {
    id: "ai",
    label: "AI Moderation",
    settings: [
      {
        key: "ai.openai_api_key",
        label: "OpenAI API Key",
        description:
          "API key used for OpenAI content moderation. Stored encrypted. Leave blank to keep existing value.",
        type: "text",
        placeholder: "sk-...",
        sensitive: true,
      },
      {
        key: "ai.moderation_on_res",
        label: "Enable Moderation for Responses",
        description:
          "Run OpenAI content moderation on each response before publishing the creation event.",
        type: "boolean",
      },
      {
        key: "ai.moderation_on_thread",
        label: "Enable Moderation for Threads",
        description:
          "Run OpenAI content moderation on each new thread (title + body) before publishing the creation event.",
        type: "boolean",
      },
      {
        key: "ai.llm_moderation_on_thread",
        label: "Enable LLM Moderation for Threads",
        description:
          "Check new threads (title + body) with an LLM in batches in eddist-persistence and publish verdicts. Uses the OpenAI API key above.",
        type: "boolean",
      },
      {
        key: "ai.llm_moderation_unsafe_threads",
        label: "Use LLM Verdicts for Safe Mode",
        description:
          'Decide which threads safe mode hides from LLM verdicts (violations and NSFW threads) instead of the OpenAI moderation API. Requires LLM moderation to be enabled; turn off "Enable Moderation for Threads" once this is on.',
        type: "boolean",
      },
      {
        key: "ai.llm_moderation_model",
        label: "LLM Moderation Model",
        description: "Model for LLM thread moderation. Leave blank for gpt-5.6-luna.",
        type: "text",
        placeholder: "gpt-5.6-luna",
      },
      {
        key: "ai.llm_moderation_interval_seconds",
        label: "LLM Moderation Interval (seconds)",
        description:
          "How many seconds of new threads are batched into one LLM request. Shorter means faster safe-mode updates but more tokens per day, because the instructions are sent with every request. Leave blank for 120; clamped to 10-3600.",
        type: "text",
        placeholder: "120",
      },
      {
        key: "ai.llm_moderation_instructions",
        label: "LLM Moderation Instructions",
        description:
          "Moderation policy given to the LLM, written against your terms of service. Required: while empty, batches are dropped. The output format is appended automatically; clause keys must be defamation, ip_infringement, personal_info, illegal, violent_or_csam, misinformation, spam or discrimination.",
        type: "textarea",
      },
    ],
  },
  {
    id: "cdn",
    label: "CDN",
    settings: [
      {
        key: "cdn.cloudflare_purge_enabled",
        label: "Purge Archived Dat from Cloudflare",
        description:
          "Purge an archived thread's /kako/ dat and its dat-to-kako redirect from the Cloudflare cache whenever it is deleted, edited or a response is deleted. While on, Cloudflare caches those URLs for 7 days instead of 1 hour (kako) and 1 day (redirect). Requires the three settings below. Server settings refresh every 5 minutes.",
        type: "boolean",
      },
      {
        key: "cdn.cloudflare_api_token",
        label: "Cloudflare API Token",
        description:
          "API token with the Zone > Cache Purge permission for the zone below. Stored encrypted. Leave blank to keep existing value.",
        type: "text",
        sensitive: true,
      },
      {
        key: "cdn.cloudflare_zone_id",
        label: "Cloudflare Zone ID",
        description: "ID of the Cloudflare zone the BBS is served from.",
        type: "text",
      },
      {
        key: "cdn.cloudflare_purge_base_urls",
        label: "Cloudflare Purge Origins",
        description:
          "Comma-separated public origins of the BBS whose URLs are purged. List every domain in the zone that serves dat files.",
        type: "text",
        placeholder: "https://bbs.example.com,https://alt.example.com",
      },
    ],
  },
];

const KNOWN_SETTINGS = SETTING_GROUPS.flatMap((group) => group.settings);

const MASKED_VALUE = "***";

const isSensitive = (def: SettingDefinition) => def.type === "text" && def.sensitive === true;

/** The value a setting has when nothing is stored, matching what the server assumes. */
const defaultValue = (def: SettingDefinition) => {
  if (def.type === "boolean") return "false";
  if (def.type === "select") return def.options[0].value;
  return "";
};

const ServerSettings = () => {
  const { data: settings } = getServerSettings();
  const upsertMutation = useUpsertServerSetting();

  const settingMap = useMemo(
    () => new Map(settings?.map((s) => [s.setting_key, s]) ?? []),
    [settings],
  );

  const [values, setValues] = useState<Record<string, string>>({});
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    const initial: Record<string, string> = {};
    for (const def of KNOWN_SETTINGS) {
      const existing = settingMap.get(def.key);
      if (!isSensitive(def)) {
        initial[def.key] = existing?.value ?? defaultValue(def);
      } else {
        // Server returns "***" for sensitive fields already set; start empty so the user types a new value.
        initial[def.key] = "";
      }
    }
    setValues(initial);
  }, [settingMap]);

  const handleToggle = (key: string, checked: boolean) => {
    setValues((prev) => ({ ...prev, [key]: checked ? "true" : "false" }));
  };

  const handleText = (key: string, value: string) => {
    setValues((prev) => ({ ...prev, [key]: value }));
  };

  /** Sensitive fields count as changed only once a new value is typed: empty and "***" keep the stored secret. */
  const isChanged = (def: SettingDefinition) => {
    const currentValue = values[def.key] ?? "";
    if (!isSensitive(def)) {
      return currentValue !== (settingMap.get(def.key)?.value ?? defaultValue(def));
    }
    return currentValue.length > 0 && currentValue !== MASKED_VALUE;
  };

  const handleSave = async () => {
    setSaving(true);
    try {
      for (const def of KNOWN_SETTINGS.filter(isChanged)) {
        await upsertMutation.mutateAsync({
          body: {
            setting_key: def.key,
            value: values[def.key] ?? "",
            description: def.description,
          },
        });
      }
    } finally {
      setSaving(false);
    }
  };

  const hasChanges = KNOWN_SETTINGS.some(isChanged);

  return (
    <div className="p-4">
      <h1 className="text-2xl font-bold mb-6">Server Settings</h1>

      <div className="max-w-2xl">
        <Tabs aria-label="Server settings groups" variant="underline">
          {SETTING_GROUPS.map((group) => (
            <TabItem
              key={group.id}
              title={
                <span className="flex items-center gap-2">
                  {group.label}
                  {group.settings.some(isChanged) && (
                    <>
                      <span aria-hidden className="h-2 w-2 rounded-full bg-blue-600" />
                      <span className="sr-only">(unsaved changes)</span>
                    </>
                  )}
                </span>
              }
            >
              <div className="flex flex-col gap-6 pt-2">
                {group.settings.map((def) => (
                  <div key={def.key} className="flex flex-col gap-1">
                    {def.type === "boolean" ? (
                      <>
                        <div className="flex items-center gap-3">
                          <Checkbox
                            id={def.key}
                            checked={values[def.key] === "true"}
                            onChange={(e) => handleToggle(def.key, e.target.checked)}
                          />
                          <Label htmlFor={def.key} className="text-base">
                            {def.label}
                          </Label>
                        </div>
                        <HelperText className="ml-7">{def.description}</HelperText>
                      </>
                    ) : def.type === "select" ? (
                      <>
                        <Label htmlFor={def.key} className="text-base">
                          {def.label}
                        </Label>
                        <Select
                          id={def.key}
                          value={values[def.key] ?? def.options[0].value}
                          onChange={(e) => handleText(def.key, e.target.value)}
                        >
                          {def.options.map((option) => (
                            <option key={option.value} value={option.value}>
                              {option.label}
                            </option>
                          ))}
                        </Select>
                        <HelperText>{def.description}</HelperText>
                      </>
                    ) : def.type === "textarea" ? (
                      <>
                        <Label htmlFor={def.key} className="text-base">
                          {def.label}
                        </Label>
                        <Textarea
                          id={def.key}
                          rows={16}
                          placeholder={def.placeholder}
                          value={values[def.key] ?? ""}
                          onChange={(e) => handleText(def.key, e.target.value)}
                          className="font-mono text-sm"
                        />
                        <HelperText>{def.description}</HelperText>
                      </>
                    ) : (
                      <>
                        <Label htmlFor={def.key} className="text-base">
                          {def.label}
                          {settingMap.get(def.key)?.value === MASKED_VALUE && (
                            <span className="ml-2 text-xs text-gray-500 font-normal">
                              (already set)
                            </span>
                          )}
                        </Label>
                        <TextInput
                          id={def.key}
                          type={def.sensitive ? "password" : "text"}
                          placeholder={def.placeholder}
                          value={values[def.key] ?? ""}
                          onChange={(e) => handleText(def.key, e.target.value)}
                          autoComplete="off"
                        />
                        <HelperText>{def.description}</HelperText>
                      </>
                    )}
                  </div>
                ))}
              </div>
            </TabItem>
          ))}
        </Tabs>

        <div className="mt-6">
          <Button onClick={handleSave} disabled={saving || !hasChanges}>
            {saving ? "Saving..." : "Save"}
          </Button>
        </div>
      </div>
    </div>
  );
};

export default ServerSettings;
