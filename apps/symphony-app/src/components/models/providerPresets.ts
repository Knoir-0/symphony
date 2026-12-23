import type { ExternalProviderProtocol } from "../../types";

export interface ProviderPreset {
  id: string;
  name: string;
  protocol: ExternalProviderProtocol;
  baseUrl: string;
  description: string;
}

export const PROVIDER_PRESETS: ProviderPreset[] = [
  {
    id: "anthropic",
    name: "Anthropic",
    protocol: "anthropic",
    baseUrl: "https://api.anthropic.com",
    description: "Claude Messages API",
  },
  {
    id: "gemini",
    name: "Google Gemini",
    protocol: "gemini",
    baseUrl: "https://generativelanguage.googleapis.com/v1beta",
    description: "Gemini API",
  },
  {
    id: "openrouter",
    name: "OpenRouter",
    protocol: "open_ai_compatible",
    baseUrl: "https://openrouter.ai/api/v1",
    description: "Multi-provider gateway",
  },
  {
    id: "groq",
    name: "Groq",
    protocol: "open_ai_compatible",
    baseUrl: "https://api.groq.com/openai/v1",
    description: "Low-latency LPU inference",
  },
  {
    id: "custom",
    name: "Custom Endpoint",
    protocol: "open_ai_compatible",
    baseUrl: "http://localhost:11434/v1",
    description: "Ollama, vLLM, LM Studio, LiteLLM",
  },
];

export function protocolLabel(protocol: ExternalProviderProtocol): string {
  switch (protocol) {
    case "anthropic":
      return "Anthropic";
    case "gemini":
      return "Gemini";
    case "open_ai_compatible":
      return "OpenAI-Compatible";
  }
}

export function formatCtx(ctx?: number | null): string | null {
  if (!ctx || ctx <= 0) return null;
  if (ctx >= 1_000_000) return `${Math.round(ctx / 1_000_000)}M ctx`;
  return `${Math.round(ctx / 1_000)}k ctx`;
}
