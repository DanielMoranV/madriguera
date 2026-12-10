#!/usr/bin/env bash
# Segunda mitad de la prueba diferencial de la fase 5a.
#
# Antes: ejecutar docs/vfp/5a_diferencial.prg en VFP 9, que crea DIF en las
# carpetas A y B y hace los cambios en A. Este script hace los mismos cambios
# en B con Madriguera y compara A y B byte a byte.
#
# Uso: docs/vfp/5a_diferencial.sh [carpeta con A y B] [binario madriguera]
set -euo pipefail

BASE="${1:-/mnt/sistemas/SoporteTi/dif}"
M="${2:-./target/release/madriguera}"
A="$BASE/A"
B="$BASE/B"
CFG="$(mktemp --suffix=.toml)"
trap 'rm -f "$CFG"' EXIT

cat > "$CFG" <<EOF
[fuentes.dif_a]
ruta = "$A"

[fuentes.dif_b]
ruta = "$B"
modo = "escritura"
prueba_de = "dif_a"
EOF

w() { "$M" -c "$CFG" "$@" --aplicar --auditoria "$B/auditoria.jsonl" >/dev/null; }

w cambiar dif_b.dif --recno 1 \
    --poner N=-3.5 --poner F=2.125 --poner I=-7 --poner B=2.75 \
    --poner Y=99.0001 --poner D=2026-12-10 --poner T=2026-12-10T08:30:15 \
    --poner L=T --poner CN=NULL
w borrar dif_b.dif --recno 2
w cambiar dif_b.dif --recno 3 \
    --poner N= --poner F= --poner D= --poner T= --poner L= --poner DN=NULL

for f in DIF.DBF DIF.CDX; do
    a="$(find "$A" -maxdepth 1 -iname "$f" | head -1)"
    b="$(find "$B" -maxdepth 1 -iname "$f" | head -1)"
    if cmp -s "$a" "$b"; then
        echo "$f: idéntico"
    else
        echo "$f: DISTINTO (offset, octal VFP, octal Madriguera):"
        cmp -l "$a" "$b" | head -40 || true
    fi
done
"$M" validar-indice "$(find "$B" -maxdepth 1 -iname DIF.DBF | head -1)"
