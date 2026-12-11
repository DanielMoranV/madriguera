#!/usr/bin/env bash
# Segunda mitad de la prueba diferencial de la fase 5c (campos indexados).
#
# Antes: ejecutar docs/vfp/5c_diferencial.prg en VFP 9, que crea DIFC en las
# carpetas A y B, hace los cambios en A, los anota en ops.txt y guarda el CDX
# tras cada uno en snap/. Este script hace los mismos cambios en B con
# Madriguera y compara: el CDX tras cada paso (dice el primero que difiere y
# guarda ahí la copia de Madriguera) y, al final, el DBF byte a byte. El CDX
# debe ser idéntico salvo la cola sin usar de los nodos interiores, donde VFP
# deja restos de su memoria (docs/LECCIONES.md, 20g).
#
# Uso: docs/vfp/5c_diferencial.sh [carpeta con A, B y ops.txt] [binario madriguera]
set -euo pipefail

BASE="${1:-/mnt/sistemas/SoporteTi/dif5c3}"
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

cat > "$TMP/comparar.py" <<'FIN'
import struct, sys
a = open(sys.argv[1], 'rb').read()
b = open(sys.argv[2], 'rb').read()
u16 = lambda d, o: struct.unpack_from('<H', d, o)[0]
u32 = lambda d, o: struct.unpack_from('<I', d, o)[0]

def interiores(raiz, kl, salida):
    """Nodos interiores bajo raiz -> longitud de clave."""
    pila = [raiz]
    while pila:
        p = pila.pop()
        if a[p] & 2:
            continue
        salida[p] = kl
        n = u16(a, p + 2)
        for i in range(n):
            e = p + 12 + i * (kl + 8)
            pila.append(struct.unpack_from('>I', a, e + kl + 4)[0])

def hojas(raiz, kl):
    """(registro) de las entradas de las hojas: en el directorio, la cabecera de cada tag."""
    p = raiz
    while not a[p] & 2:
        p = struct.unpack_from('>I', a, p + 12 + kl + 4)[0]
    while p != 0xFFFFFFFF:
        n, w, mascara = u16(a, p + 2), a[p + 23], u32(a, p + 14)
        for i in range(n):
            yield int.from_bytes(a[p + 24 + i * w:p + 24 + (i + 1) * w], 'little') & mascara
        p = u32(a, p + 8)

kl_de = {}
interiores(u32(a, 0), 10, kl_de)
tags = list(hojas(u32(a, 0), 10))
for cab in tags:
    interiores(u32(a, cab), u16(a, cab + 12), kl_de)

if len(a) != len(b):
    print(f'DISTINTO: tamaño {len(a)} (VFP) y {len(b)} (Madriguera)')
    sys.exit(1)
malas, colas = [], 0
for p in range(0, len(a), 512):
    x, y = a[p:p + 512], b[p:p + 512]
    if p == 0:
        # Contador de cambios (bytes 8-11): VFP no lo toca con la tabla
        # abierta en exclusiva, Madriguera siempre (LECCIONES.md, 20k).
        x, y = x[:8] + x[12:], y[:8] + y[12:]
    if x == y:
        continue
    if p in kl_de:
        fin = 12 + u16(a, p + 2) * (kl_de[p] + 8)
        if x[:fin] == y[:fin] and not y[fin:].strip(b'\0'):
            colas += 1
            continue
    malas.append(p)
if malas:
    print(f'DISTINTO en {len(malas)} páginas: {malas[:10]}')
    sys.exit(1)
print(f'idéntico ({len(tags)} tags; {colas} nodos interiores difieren solo en la cola, que VFP no limpia)')
FIN

w() { "$M" -c "$CFG" "$@" --aplicar --auditoria "$B/auditoria.jsonl" >/dev/null; }
cdx_b() { find "$B" -maxdepth 1 -iname DIFC.CDX | head -1; }

n=0
primero=""
while IFS= read -r linea; do
    linea="${linea%$'\r'}"
    [ -z "$linea" ] && continue
    IFS='|' read -r -a partes <<<"$linea"
    rec="${partes[0]}"
    if [ "${partes[1]}" = borrar ]; then
        w borrar dif_b.difc --recno "$rec"
    else
        args=()
        for p in "${partes[@]:1}"; do args+=(--poner "$p"); done
        w cambiar dif_b.difc --recno "$rec" "${args[@]}"
    fi
    n=$((n + 1))
    foto="$(find "$BASE/snap" -maxdepth 1 -iname "$(printf %03d "$n").cdx" | head -1)"
    if [ -z "$primero" ] && [ -n "$foto" ] &&
        ! salida="$(python3 -I "$TMP/comparar.py" "$foto" "$(cdx_b)")"; then
        primero="$n"
        echo "Primer paso distinto: $n ($linea): $salida"
        cp "$(cdx_b)" "$BASE/madriguera_$(printf %03d "$n").cdx"
    fi
done <"$BASE/ops.txt"
echo "$n operaciones aplicadas en B"

a="$(find "$A" -maxdepth 1 -iname DIFC.DBF | head -1)"
b="$(find "$B" -maxdepth 1 -iname DIFC.DBF | head -1)"
if cmp -s "$a" "$b"; then
    echo "DIFC.DBF: idéntico"
else
    echo "DIFC.DBF: DISTINTO (offset, octal VFP, octal Madriguera):"
    cmp -l "$a" "$b" | head -20 || true
fi

printf 'DIFC.CDX: '
python3 -I "$TMP/comparar.py" "$(find "$A" -maxdepth 1 -iname DIFC.CDX | head -1)" "$(cdx_b)" || true
"$M" -c "$CFG" validar-indice dif_b.difc
