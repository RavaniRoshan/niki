<!--
  Mirrored from docs/niki/PROVIDERS.md by docs-site/scripts/sync-docs.mjs.
  Do not edit this copy: edit the source file and run `npm run sync`.
  source-sha256: 863faebee9f45dfb7435bfffdd937f6fa7874b3934db5ef864689baa1eace8c8
-->
# Providers

Niki Agent speaks two wire protocols: the OpenAI chat-completions API and the
Anthropic messages API. Eleven providers have a built-in block — an endpoint and
a key variable that ship with the binary — so naming one of them in
`config.toml` is all an install needs. Any other endpoint that speaks one of the
two protocols is a `[providers.<name>]` block.

There is nothing to install behind a provider: the client is compiled in.

The configuration file is `$NIKI_HOME/config.toml` when `NIKI_HOME` is set,
otherwise `~/.niki/config.toml`. `--config <PATH>` selects another file.

## Built-in providers

| Name | Key environment variable | Endpoint |
| --- | --- | --- |
| `anthropic` | `ANTHROPIC_API_KEY` | `https://api.anthropic.com` (Anthropic messages) |
| `openai` | `OPENAI_API_KEY` | `https://api.openai.com/v1` |
| `google_genai` | `GOOGLE_API_KEY` | `https://generativelanguage.googleapis.com/v1beta/openai` |
| `ollama` | none | `http://localhost:11434/v1` |
| `openrouter` | `OPENROUTER_API_KEY` | `https://openrouter.ai/api/v1` |
| `nvidia` | `NVIDIA_API_KEY` | `https://integrate.api.nvidia.com/v1` |
| `groq` | `GROQ_API_KEY` | `https://api.groq.com/openai/v1` |
| `together` | `TOGETHER_API_KEY` | `https://api.together.xyz/v1` |
| `deepseek` | `DEEPSEEK_API_KEY` | `https://api.deepseek.com/v1` |
| `mistralai` | `MISTRAL_API_KEY` | `https://api.mistral.ai/v1` |
| `xai` | `XAI_API_KEY` | `https://api.x.ai/v1` |

Every provider except Anthropic uses the OpenAI-compatible protocol; Anthropic
uses its own messages API. Google Gemini is reached through the OpenAI-compatible
surface of the Gemini API, so it needs no separate client.

An environment variable is the only place a key is read from, unless one was
stored with `/connect`. That flow writes the key to `credentials.toml` beside
`config.toml`, written atomically with owner-only permissions, and a stored key outranks the variable.
Export it in the shell that starts `niki`, or store it once in the app:

```bash
export ANTHROPIC_API_KEY=sk-ant-...
niki --model anthropic:my-model -n "summarize this repo"
```

In the full-screen app, `/connect` lists the eleven built-ins and one custom
row, asks for the key, then for a model, and switches the session over:

```text
/connect
```

`Enter` on an empty key field means "use the environment variable". The key is
never echoed: the field draws asterisks, and the value never reaches
`config.toml`.

Ollama needs no key: it is a local daemon, and the client treats it as keyless.
Set `base_url` in a `[providers.ollama]` block to point at a server on another
machine.

## Choosing a model

`--model <provider:model>` selects one for a run; `/model` picks in the app.
Without either, `[models].default` decides:

```toml
[models]
default = "groq:openai/gpt-oss-120b"
```

The picker reads `[models].default` first, then every `provider:model` pair in a
provider block's `models` array:

```toml
[providers.groq]
models = ["openai/gpt-oss-120b", "qwen/qwen3.8-27b"]
```

A built-in provider has no model list of its own, so it runs from `--model` or
the default but does not appear in the picker unless a block adds `models`.

## Reasoning effort

Effort asks the model to spend more or less reasoning before answering:

```toml
[models]
default = "groq:openai/gpt-oss-120b"
effort = "high"
```

`low`, `medium` and `high` choose a level; `default` keeps the provider's own
default. `--effort <level>` overrides the configured value for one run, and
`/effort [low|medium|high|default]` changes it for the running session; with no
argument `/effort` reports the current level. The footer shows `effort high`
beside the approval mode and `/status` carries an `effort` row.

On the wire, the OpenAI-compatible adapter sends `"reasoning_effort"` and the
Anthropic adapter sends `"output_config": {"effort": …}`. When no level is set
neither field is sent, so requests stay byte-for-byte what they were before the
setting existed. Support is the provider and model's fact: a model that ignores
or refuses the field answers as usual, and an error leaves the conversation
intact so switching level or model retries cleanly.

## Images

A prompt can carry images: `Ctrl+V` takes the clipboard, a paste of file paths
attaches them, `/image <path>` attaches by name, and `niki -n "…" --image a.png`
does the same headlessly. The tools can also hand an image back — `read_file`
on a `.png` returns the bytes instead of garbage text — so a vision model can
look at a screenshot it just took.

- **Four types:** PNG, JPEG, GIF and WebP. The type is read from the bytes, not
  the extension, so a misnamed file is still sent correctly and anything else is
  refused before the request is made.
- **Up to 20 images per prompt, 5 MB each.** A larger file is refused with the
  size it had; an image past the count is refused with the limit.
- **Wire format.** The OpenAI adapter sends a `data:` URL in an `image_url`
  part; the Anthropic adapter sends a `base64` `image` source block. A prompt
  with no images is byte-for-byte what it was before, so a text-only model sees
  no difference.
- **A text-only model.** The vendor's 400 becomes one sentence naming the model
  and the fix, instead of the vendor's JSON:
  `groq model openai/gpt-oss-120b does not accept image input; remove the
  attachment or switch models`. The turn is not lost; the rest of the
  conversation still runs.

Whether a given model reads images is the provider's fact, not this client's:
the request is always well-formed, and the refusal above is what a text-only
model returns.

## Any OpenAI-compatible endpoint

A gateway that speaks the chat-completions API is a configuration block, not a
code change. Add it to `~/.niki/config.toml` and it appears in `/model`:

```toml
[providers.kimi]
display_name = "Kimi"
base_url = "https://api.moonshot.ai/v1"
api_key_env = "MOONSHOT_API_KEY"
models = ["kimi-k3", "kimi-k2.7-code", "kimi-k2.6"]
```

A gateway that serves the Anthropic messages wire instead sets the protocol:

```toml
[providers.gateway]
display_name = "Shared Gateway"
protocol = "anthropic"
base_url = "https://gateway.example/v1"
api_key_env = "GATEWAY_API_KEY"
models = ["anthropic-large", "anthropic-small"]
```

`protocol` takes `openai` or `anthropic`; `openai-compatible` and
`openai_compatible` are also accepted. Without it, the protocol is inferred from
the block and defaults to OpenAI-compatible, which is right for most gateways.

## The provider table

Every key in `[providers.<name>]` is optional except the ones a gateway needs.

| Key | Meaning |
| --- | --- |
| `display_name` | The label shown in `/model`. |
| `models` | The model IDs this provider offers. |
| `base_url` | The API endpoint. |
| `api_key_env` | The environment variable that holds the key. Names the variable, never the key. |
| `protocol` | `openai` or `anthropic`. Overrides the inferred protocol. |
| `keyless` | `true` for an endpoint that checks no credential, such as a local daemon. |

Unknown keys are ignored, so a file written for a later release still loads.

## When a key is missing

A key is never written to disk by the client; it is read from the environment
each run. Naming a provider whose key variable is unset fails before the request
leaves the machine, with the variable to set:

```text
niki: groq needs an API key: set GROQ_API_KEY
```

The exit status is 1. The picker does not check keys, so a provider with
`models` still appears when its key is unset — starting a turn with it reports
the same error.

---

Source: [`docs/niki/PROVIDERS.md`](https://github.com/RavaniRoshan/niki/blob/niki-agent/docs/niki/PROVIDERS.md) in the Niki Agent repository.
