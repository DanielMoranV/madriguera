#!/usr/bin/env bash
# Segunda mitad de la prueba diferencial de la fase 5b (memos).
#
# Antes: ejecutar docs/vfp/5b_diferencial.prg en VFP 9, que crea DIFM en las
# carpetas A y B y hace los cambios en A. Este script hace los mismos cambios
# en B con Madriguera y compara A y B byte a byte.
#
# Uso: docs/vfp/5b_diferencial.sh [carpeta con A y B] [binario madriguera]
set -euo pipefail

BASE="${1:-/mnt/sistemas/SoporteTi/dif5b}"
M="${2:-./target/release/madriguera}"
A="$BASE/A"
B="$BASE/B"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
CFG="$TMP/madriguera.toml"

cat > "$CFG" <<FIN
[fuentes.dif_a]
ruta = "$A"

[fuentes.dif_b]
ruta = "$B"
modo = "escritura"
prueba_de = "dif_a"
FIN

w() { "$M" -c "$CFG" "$@" --aplicar --auditoria "$B/auditoria.jsonl" >/dev/null; }
rep() { printf "$1%.0s" $(seq 1 "$2"); }

printf '\000\001\377' > "$TMP/binario"
printf 'ñandú\r\nárbol' > "$TMP/acentos"

w cambiar dif_b.difm --recno 1 --poner m=otro
w cambiar dif_b.difm --recno 2 --poner "m=$(rep y 57)"
w cambiar dif_b.difm --recno 3 --poner "m=$(rep z 200)"
w cambiar dif_b.difm --recno 4 --poner m=nuevo
w cambiar dif_b.difm --recno 5 --poner m=
w cambiar dif_b.difm --recno 6 --poner mn=NULL
w cambiar dif_b.difm --recno 7 --poner-archivo "mb=$TMP/binario"
w cambiar dif_b.difm --recno 8 --poner-archivo "m=$TMP/acentos"

for f in DIFM.DBF DIFM.FPT; do
    a="$(find "$A" -maxdepth 1 -iname "$f" | head -1)"
    b="$(find "$B" -maxdepth 1 -iname "$f" | head -1)"
    if cmp -s "$a" "$b"; then
        echo "$f: idéntico"
    else
        echo "$f: DISTINTO ($(stat -c %s "$a") y $(stat -c %s "$b") bytes; offset, octal VFP, octal Madriguera):"
        cmp -l "$a" "$b" | head -40 || true
    fi
done
"$M" volcar "$(find "$B" -maxdepth 1 -iname DIFM.DBF | head -1)"
