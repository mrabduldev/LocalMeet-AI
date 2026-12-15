"""Convert a Hugging Face Whisper checkpoint (model.safetensors) to the mlx_whisper layout.

Usage: RUNTIME/asr/bin/python scripts/runtime/convert-hf-whisper.py HF_DIR OUTPUT_DIR

Writes OUTPUT_DIR/config.json and OUTPUT_DIR/weights.safetensors (float16). Weight names map
one-to-one; only the two convolutions change layout (PyTorch out,in,k -> MLX out,k,in). The encoder's
positional embedding is not stored: mlx_whisper computes the same fixed sinusoids, which this
script checks. Alignment heads for word timestamps come from generation_config.json.
"""
import json
import pathlib
import re
import sys

import mlx.core as mx
import numpy as np

source, output = (pathlib.Path(arg) for arg in sys.argv[1:3])
if output.exists():
    raise SystemExit(f"{output} already exists.")
hf = json.loads((source / "config.json").read_text())
if hf.get("architectures") != ["WhisperForConditionalGeneration"]:
    raise SystemExit("Not a Whisper checkpoint.")
weights = mx.load(str(source / "model.safetensors"))

RENAMES = [
    (r"^model\.(encoder|decoder)\.layers\.(\d+)\.", r"\1.blocks.\2."),
    (r"\.self_attn\.q_proj\.", ".attn.query."), (r"\.self_attn\.k_proj\.", ".attn.key."),
    (r"\.self_attn\.v_proj\.", ".attn.value."), (r"\.self_attn\.out_proj\.", ".attn.out."),
    (r"\.self_attn_layer_norm\.", ".attn_ln."),
    (r"\.encoder_attn\.q_proj\.", ".cross_attn.query."), (r"\.encoder_attn\.k_proj\.", ".cross_attn.key."),
    (r"\.encoder_attn\.v_proj\.", ".cross_attn.value."), (r"\.encoder_attn\.out_proj\.", ".cross_attn.out."),
    (r"\.encoder_attn_layer_norm\.", ".cross_attn_ln."),
    (r"\.fc1\.", ".mlp1."), (r"\.fc2\.", ".mlp2."), (r"\.final_layer_norm\.", ".mlp_ln."),
    (r"^model\.encoder\.conv", "encoder.conv"),
    (r"^model\.encoder\.layer_norm\.", "encoder.ln_post."),
    (r"^model\.decoder\.layer_norm\.", "decoder.ln."),
    (r"^model\.decoder\.embed_tokens\.weight$", "decoder.token_embedding.weight"),
    (r"^model\.decoder\.embed_positions\.weight$", "decoder.positional_embedding"),
]


def sinusoids(length, channels, max_timescale=10000):
    increment = np.log(max_timescale) / (channels // 2 - 1)
    inv = np.exp(-increment * np.arange(channels // 2))
    scaled = np.arange(length)[:, None] * inv[None, :]
    return np.concatenate([np.sin(scaled), np.cos(scaled)], axis=1)


converted = {}
for name, value in weights.items():
    if name == "model.encoder.embed_positions.weight":
        drift = float(np.abs(np.array(value.astype(mx.float32)) - sinusoids(*value.shape)).max())
        if drift > 1e-2:
            raise SystemExit(f"Encoder positional embedding differs from fixed sinusoids by {drift}.")
        continue
    if name == "proj_out.weight":  # tied to the token embedding
        continue
    new = name
    for pattern, replacement in RENAMES:
        new = re.sub(pattern, replacement, new)
    if new.startswith("model."):
        raise SystemExit(f"Unmapped weight: {name}")
    if re.match(r"encoder\.conv[12]\.weight$", new):
        value = value.transpose(0, 2, 1)
    converted[new] = value.astype(mx.float16)

heads = json.loads((source / "generation_config.json").read_text()).get("alignment_heads")
if heads:
    converted["alignment_heads"] = mx.array(heads, dtype=mx.int64)

config = {
    "n_mels": hf["num_mel_bins"], "n_audio_ctx": hf["max_source_positions"], "n_audio_state": hf["d_model"],
    "n_audio_head": hf["encoder_attention_heads"], "n_audio_layer": hf["encoder_layers"],
    "n_vocab": hf["vocab_size"], "n_text_ctx": hf["max_target_positions"], "n_text_state": hf["d_model"],
    "n_text_head": hf["decoder_attention_heads"], "n_text_layer": hf["decoder_layers"], "model_type": "whisper",
}
output.mkdir(parents=True)
(output / "config.json").write_text(json.dumps(config, indent=4) + "\n")
mx.save_safetensors(str(output / "weights.safetensors"), converted)
print(f"{len(converted)} tensors, alignment heads {heads}, config {config}")
