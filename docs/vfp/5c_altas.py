"""Segunda mitad del experimento de altas de la fase 5c.

Antes: docs/vfp/5c_altas.prg en VFP 9, que deja en una carpeta base/ (tabla
ALT vacía), snap/NNN.* (tras cada alta) y ops.txt. Este script copia base/ a
una carpeta temporal, repite cada alta con `madriguera agregar` y compara
tras cada paso el DBF (salvo la fecha de la cabecera), el CDX (salvo la cola
sin usar de los nodos interiores, docs/LECCIONES.md 20g) y el FPT con las
copias de VFP. Se para en el primer paso distinto y guarda ahí la copia.

Uso: python3 -I docs/vfp/5c_altas.py CARPETA_VFP BINARIO_MADRIGUERA CARPETA_TEMPORAL
"""
import os, shutil, struct, subprocess, sys
D, M, T = sys.argv[1], sys.argv[2], sys.argv[3]
if os.path.exists(T) and os.listdir(T):
    sys.exit(f'{T} debe no existir o estar vacía')
os.makedirs(T + '/b')
for ext in ('dbf', 'cdx', 'fpt'):
    shutil.copy(f'{D}/base/alt.{ext}', f'{T}/b/ALT.{ext.upper()}')
open(T + '/vacio', 'wb').close()
open(T + '/cfg.toml', 'w').write(f'[fuentes.a]\nruta = "{D}"\n\n[fuentes.b]\nruta = "{T}/b"\nmodo = "escritura"\nprueba_de = "a"\n')
u16 = lambda d, o: struct.unpack_from('<H', d, o)[0]
u32 = lambda d, o: struct.unpack_from('<I', d, o)[0]

def cmp_cdx(a, b):
    if len(a) != len(b):
        return f'tamaño {len(a)} vs {len(b)}'
    kl_de = {}
    def interiores(raiz, kl):
        pila = [raiz]
        while pila:
            p = pila.pop()
            if a[p] & 2: continue
            kl_de[p] = kl
            for i in range(u16(a, p + 2)):
                pila.append(struct.unpack_from('>I', a, p + 12 + i * (kl + 8) + kl + 4)[0])
    interiores(u32(a, 0), 10)
    p = u32(a, 0)
    while not a[p] & 2: p = struct.unpack_from('>I', a, p + 12 + 14)[0]
    while p != 0xFFFFFFFF:
        n, w, m = u16(a, p + 2), a[p + 23], u32(a, p + 14)
        for i in range(n):
            cab = int.from_bytes(a[p + 24 + i * w:p + 24 + (i + 1) * w], 'little') & m
            interiores(u32(a, cab), u16(a, cab + 12))
        p = u32(a, p + 8)
    malas = []
    for p in range(0, len(a), 512):
        x, y = a[p:p + 512], b[p:p + 512]
        if p == 0:
            # Contador de cambios (bytes 8-11): VFP no lo toca con la tabla
            # abierta en exclusiva, Madriguera siempre (LECCIONES.md, 20k).
            x, y = x[:8] + x[12:], y[:8] + y[12:]
        if x == y: continue
        if p in kl_de:
            fin = 12 + u16(a, p + 2) * (kl_de[p] + 8)
            if x[:fin] == y[:fin] and not y[fin:].strip(b'\0'): continue
        malas.append(p)
    return f'páginas {malas}' if malas else None

primero = None
for linea in open(D + '/ops.txt', encoding='latin-1').read().splitlines():
    if not linea.strip(): continue
    partes = linea.split('|')
    paso, forma = int(partes[0]), partes[1]
    args = []
    valores = partes[2:]
    if forma == 'nullon':
        # Con SET NULL ON, VFP deja NULL los campos que no se nombran; la CLI
        # trabaja como SET NULL OFF, así que se piden explícitamente.
        valores += ['cn=NULL', 'nn=NULL', 'dn=NULL', 'ln=NULL']
    for v in valores:
        c, _, x = v.partition('=')
        if c == 'mb':
            ruta = f'{T}/mb{paso}'
            open(ruta, 'wb').write(x.encode('latin-1').decode('unicode_escape').encode('latin-1'))
            args += ['--poner-archivo', f'mb={ruta}']
        elif c == 'm' and x:
            ruta = f'{T}/m{paso}'
            open(ruta, 'wb').write(x.replace('\\r\\n', '\r\n').encode('latin-1'))
            args += ['--poner-archivo', f'm={ruta}']
        elif c == 'b' and x:
            # VFP guarda el double sin redondear; ops.txt lo anota con 2 decimales.
            reg = open(f'{D}/snap/{paso:03d}.dbf', 'rb').read()
            hl, rl, n = u16(reg, 8), u16(reg, 10), u32(reg, 4)
            exacto = struct.unpack_from('<d', reg, hl + (n - 1) * rl + 37)[0]  # B, en el byte 37
            args += ['--poner', f'b={exacto!r}']
        else:
            args += ['--poner', f'{c}={x}']
    r = subprocess.run([M, '-c', T + '/cfg.toml', 'agregar', 'b.alt', *args, '--aplicar',
                        '--auditoria', T + '/aud.jsonl'], capture_output=True, text=True)
    if r.returncode:
        print(f'paso {paso} ({forma}): error {r.stderr.strip()}'); break
    difs = []
    for ext in ('dbf', 'cdx', 'fpt'):
        a = open(f'{D}/snap/{paso:03d}.{ext}', 'rb').read()
        b = open(f'{T}/b/ALT.{ext.upper()}', 'rb').read()
        if ext == 'dbf':
            a, b = a[:1] + a[4:], b[:1] + b[4:]   # sin la fecha
            if a != b:
                difs.append('dbf ' + str([i if i == 0 else i + 3 for i in range(min(len(a), len(b))) if a[i] != b[i]][:12]) + f' tamaños {len(a)} {len(b)}')
        elif ext == 'cdx':
            m = cmp_cdx(a, b)
            if m: difs.append('cdx ' + m)
        elif a != b:
            difs.append(f'fpt distinto ({len(a)} vs {len(b)})')
    if difs:
        print(f'paso {paso} ({forma}): ' + '; '.join(difs))
        shutil.copytree(T + '/b', f'{T}/paso{paso:03d}')
        primero = primero or paso
        break
else:
    print('40 pasos: DBF (salvo la fecha), CDX y FPT idénticos')
