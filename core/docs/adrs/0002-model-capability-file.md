# ADR 0002: Model input and output modalities come from an explicit JSON allowlist

- **Status:** Accepted. Implemented on branch `feat/add-suppport-for-images-in-prompts`; flip to Implemented after merge.
- **Date:** 2026-12-05 (amended 2026-12-05).
- **Decision owner:** Project architect.
- **Scope:** `core/` LLM clients (OpenAI API key, ChatGPT subscription, Anthropic API key) and server configuration.

## TL;DR

What each model accepts and produces (`text`, `image`, `audio`, `video`) comes from
`core/resources/models/capabilities.json` (compiled in; the server can load
another file from `TACHIKOMA_MODEL_CAPABILITIES_FILE`). Before any network call,
a model not declared for text input and text output fails with
`LLMError::Configuration`, and images sent to a model not declared for image
input fail with `LLMError::UnsupportedImageInput`.

## Context

Prompts can now carry images. Model IDs are free-form strings from environment
variables or the CLI. A text-only model rejects images late with a generic HTTP
400, and safe errors drop the provider body, so the cause is invisible. Silently
stripping the image would answer a different question than the user asked.
Model cards also list audio, video and non-text output (image generation,
voice). A model without text output would fail late or return content core
cannot read.

## Decision

A JSON file with a provider `default` plus exact model-ID overrides. Each entry
has non-empty `input` and `output` sets in OpenAI's model-card vocabulary:
`text`, `image`, `audio`, `video`. Unknown fields and modalities, symbolic links
and non-files are rejected. The file may describe any model. Per request,
clients require text input and text output (`LLMError::Configuration`, HTTP 400
in the web form) and, when the history has images, image input. Both checks run
before token acquisition or HTTP; earlier images count because they are resent
each turn. The file is bundled with `include_str!`. `ModelCapabilities::from_file`
and `with_model_capabilities` replace it, and the server loads
`TACHIKOMA_MODEL_CAPABILITIES_FILE` once at startup: unset or empty means the
bundled file, and an invalid file stops startup (no silent fallback). Anthropic's
default is text and image in, text out (documented for all current models).
OpenAI's default is text in, text out; listed models come from OpenAI's model
pages as of 2026-12-05.

## Rationale

- **Try anyway / denylist** — Why not: an opaque HTTP 400 after the request, and
  unknown models default to allowed.
- **Strip images for unsupported models** — Why not: a silent fallback; the model
  answers without what the user sent.
- **List in code (like strict tools)** — Why not: adding a model needs a rebuild;
  a file can be edited and loaded at runtime.
- **Require text when loading the file** (the original rule) — Why not: the file
  could not describe image-output or audio-only models; the check belongs where a
  model is used.
- **A dedicated error variant for the text rule** — Why not: more surface for no
  caller need; `Configuration` already maps to 400 and leaves agent history intact.
- **Capabilities in agent profiles** — Why not: a model's modalities do not depend
  on the agent; one server-wide file.

## Consequences

**Positive:** deterministic and tested, actionable errors, no wasted request;
the server's list can change without a rebuild.

**Negative:** the list needs upkeep; new OpenAI vision models are refused images
until listed. Audio and video can be declared but core cannot send them yet.
Strict-tool support stays in code (`clients/llm/tool_schema.rs`), so two
capability sources exist for now.

**Risks:** a listed model that loses image input (for example the deprecated
`gpt-5`) fails at the provider. The file does not record which API a model
supports, so a listed realtime or audio model passes the checks and fails at the
provider. Revisit when a third provider arrives, when core sends audio or video,
or when strict-tool support should move into the file. (The earlier "another
input modality arrives" trigger was met by this amendment.)

## Agent guidance

To let a model accept images, add it to `capabilities.json` with a dated source;
never relax the text or image checks, add a bypass, or strip images. Do not move
strict-tool support into this file without a superseding ADR.

## References

- `docs/plans/image-input-in-prompts.md`; `docs/plans/model-capability-modalities-config.md`; `core/README.md`, "Images in prompts" and "Configuration".
- [OpenAI images and vision guide](https://developers.openai.com/api/docs/guides/images-vision) and [model pages](https://developers.openai.com/api/docs/models).
- [Claude vision](https://platform.claude.com/docs/en/build-with-claude/vision) and [models overview](https://platform.claude.com/docs/en/models/overview).

## Revision History

| Date | Change | By |
|---|---|---|
| 2026-12-05 | Created | Project architect |
| 2026-12-05 | Amended: output modalities, audio/video vocabulary, text rule moved to request time, `TACHIKOMA_MODEL_CAPABILITIES_FILE` | Project architect |
