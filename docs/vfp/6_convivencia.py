"""Linux, mitad del experimento de convivencia de la fase 6.

Espera a que docs/vfp/6_convivencia.prg cree listo.txt y, mientras VFP escribe
en la misma tabla, hace con `madriguera` (la CLI, con --aplicar) cambios de
cntm, codm y mm, y altas, al azar. Cuando VFP crea fin_vfp.txt, termina, crea
fin_linux.txt y espera la comprobación de VFP. Después compara la tabla con
lo que cada uno dice haber escrito:

- cntv de cada registro = número de incrementos de VFP; codv y mv, lo último
  que escribió VFP; cntm, codm y mm, lo último que escribió Madriguera;
- cada alta de los dos está, con un id distinto (autoincremental compartido);
- el CDX corresponde a los datos (`validar-indice`) y VFP encuentra cada
  registro por cada tag (vfp_comprobacion.txt).

Una escritura perdida o un índice roto quiere decir que los bloqueos no se
excluyen.

Para encontrar el primer paso que rompe algo, tras cada escritura de
Madriguera copia CON.DBF y CON.CDX a CARPETA/snap/NNNN (con el índice
bloqueado como lo bloquea VFP, así la copia es coherente) y valida el índice.
En el primer índice roto deja de escribir; si el contador de cambios del CDX
no se mueve más que por Madriguera durante 10 s, VFP se cayó y también para.
La línea de cada paso, con la hora, queda en CARPETA/pasos_linux.txt.

Uso: python3 -I docs/vfp/6_convivencia.py CARPETA [BINARIO_MADRIGUERA]
"""
import fcntl, json, mmap, os, random, struct, subprocess, sys, tempfile, time
from collections import Counter, defaultdict

CARPETA = sys.argv[1]
M = sys.argv[2] if len(sys.argv) > 2 else './target/release/madriguera'
TMP = tempfile.mkdtemp()
CFG = os.path.join(TMP, 'madriguera.toml')
open(CFG, 'w').write(f'[fuentes.base]\nruta = "{CARPETA}/base"\n\n'
                     f'[fuentes.con]\nruta = "{CARPETA}"\nmodo = "escritura"\nprueba_de = "base"\n')


def archivo(nombre):
    for n in os.listdir(CARPETA):
        if n.lower() == nombre.lower():
            return os.path.join(CARPETA, n)
    return None


def esperar(nombre, limite):
    inicio = time.time()
    while not archivo(nombre):
        if time.time() - inicio > limite:
            sys.exit(f'no apareció {nombre}')
        time.sleep(0.3)


def registros():
    fd = os.open(archivo('con.dbf'), os.O_RDONLY)
    try:
        return struct.unpack('<I', os.pread(fd, 4, 4))[0]
    finally:
        os.close(fd)


def madriguera(*args):
    r = subprocess.run([M, '-c', CFG, *args, 'con.con', '--aplicar', '--espera-bloqueo', '10',
                        '--auditoria', os.path.join(TMP, 'auditoria.jsonl')],
                       capture_output=True, text=True)
    return r.returncode, r.stdout, r.stderr.strip()


def ofd(fd, tipo):
    fcntl.fcntl(fd, fcntl.F_OFD_SETLK, struct.pack('hhqqi4x', tipo, 0, 0x7FFFFFFE, 1, 0))


def copiar_del_servidor(origen, destino):
    """Copia leyendo del servidor, sin la caché de Linux (O_DIRECT, alineado):
    con el tamaño en caché desfasado, una lectura normal da ceros donde otro
    equipo acaba de escribir (LECCIONES 20m)."""
    fd = os.open(origen, os.O_RDONLY | os.O_DIRECT)
    try:
        partes, offset = [], 0
        while True:
            buf = mmap.mmap(-1, 1 << 20)
            n = os.preadv(fd, [buf], offset)
            partes.append(bytes(buf[:n]))
            offset += n
            if n < len(buf):
                break
    finally:
        os.close(fd)
    with open(destino, 'wb') as f:
        f.write(b''.join(partes))


def foto(n):
    """Copia DBF y CDX con el índice bloqueado; devuelve (contador, validación)."""
    destino = os.path.join(CARPETA, 'snap', f'{n:04d}')
    os.makedirs(destino)
    fd = os.open(archivo('con.cdx'), os.O_RDWR)
    try:
        inicio = time.time()
        while True:
            try:
                ofd(fd, fcntl.F_WRLCK)
                break
            except OSError:
                if time.time() - inicio > 30:
                    return None, 'no se pudo bloquear el índice para copiarlo'
                time.sleep(0.01)
        contador = struct.unpack('>I', os.pread(fd, 4, 8))[0]
        for ext in ('dbf', 'cdx', 'fpt', 'dbc', 'dct', 'dcx'):
            copiar_del_servidor(archivo('con.' + ext), os.path.join(destino, 'CON.' + ext.upper()))
    finally:
        os.close(fd)  # suelta el bloqueo
    r = subprocess.run([M, 'validar-indice', os.path.join(destino, 'CON.DBF')],
                       capture_output=True, text=True)
    if r.returncode == 0:
        return contador, 'OK'
    lineas = [l.strip() for l in (r.stdout + r.stderr).splitlines()
              if 'FALLA' in l or 'error' in l.lower() or 'registro' in l]
    return contador, 'FALLA: ' + ' / '.join(lineas)[:400]


def paso(linea):
    print(linea, flush=True)
    with open(os.path.join(CARPETA, 'pasos_linux.txt'), 'a') as f:
        f.write(linea + '\n')


print(f'esperando listo.txt en {CARPETA} ...', flush=True)
esperar('listo.txt', 3600)
rnd = random.Random(1357)
hechas, fallos = [], Counter()
n = 0
parada = None
contador_previo, momento_previo, mias = None, time.time(), 0
while not archivo('fin_vfp.txt'):
    n += 1
    op = rnd.randrange(100)
    rec = rnd.randint(1, registros())
    if op < 35:
        args, linea = ['cambiar', '--recno', str(rec), '--poner', f'CNTM={n}'], ('cntm', rec, n)
    elif op < 55:
        cod = f'MC{n:08d}'
        args, linea = ['cambiar', '--recno', str(rec), '--poner', f'CODM={cod}'], ('codm', rec, cod)
    elif op < 75:
        cod = f'MA{n:08d}'
        args, linea = ['agregar', '--poner', f'CODM={cod}'], ('alta', None, cod)
    elif op < 95:
        ruta = os.path.join(TMP, 'memo.txt')
        texto = f'M {n} ' + 'm' * (n % 300)
        open(ruta, 'w').write(texto)
        args, linea = ['cambiar', '--recno', str(rec), '--poner-archivo', f'MM={ruta}'], ('mm', rec, texto)
    else:
        cod = f'MD{n:08d}'
        args = ['cambiar', '--recno', str(rec), '--poner', f'CNTM={n}', '--poner', f'CODM={cod}']
        linea = ('cntm_codm', rec, (n, cod))
    codigo, salida, error = madriguera(*args)
    if codigo == 0:
        if linea[0] == 'alta':
            linea = ('alta', json.loads(salida)['recno'], linea[2])
        hechas.append(linea)
    else:
        fallos[error.split(':')[-1].strip()[:80] or str(codigo)] += 1
    contador, validacion = foto(n)
    paso(f'{time.strftime("%H:%M:%S")} {n:04d} {" ".join(args)} -> '
         f'{"ok" if codigo == 0 else "ERROR " + error[-150:]}; contador {contador}; indice {validacion}')
    if validacion != 'OK':
        parada = f'índice roto tras el paso {n}: Madriguera deja de escribir'
        break
    # ¿Sigue VFP vivo? Su contador avanza además del de Madriguera.
    mias += codigo == 0
    if contador_previo is None or contador is None or contador - contador_previo > mias:
        contador_previo, momento_previo, mias = contador, time.time(), 0
    elif time.time() - momento_previo > 10:
        parada = f'el contador del CDX no lo mueve nadie más desde hace 10 s: ¿VFP se cayó?'
        break
if parada:
    paso(parada)
    # Que VFP no espere 10 minutos: termina, aunque sin la comprobación final útil.
    open(os.path.join(CARPETA, 'fin_linux.txt'), 'w').write('parada')
    print('Los archivos quedan como están; cada paso, en snap/.')
    sys.exit(1)
open(os.path.join(CARPETA, 'fin_linux.txt'), 'w').write('fin')
print(f'Madriguera: {len(hechas)} escrituras hechas, {sum(fallos.values())} rechazadas')
for motivo, k in fallos.most_common():
    print(f'  {k:5}  {motivo}')

esperar('vfp_comprobacion.txt', 900)
time.sleep(2)

# ------------------------------------------------------------- lo esperado
esperado = defaultdict(dict)
cntv = Counter()
altas_vfp = altas_m = 0
for l in open(archivo('vfp_ops.txt'), encoding='latin-1').read().splitlines():
    p = l.split('|')
    if p[0] == 'cntv':
        cntv[int(p[1])] += 1
    elif p[0] == 'codv':
        esperado[int(p[1])]['CODV'] = p[2].strip()
    elif p[0] == 'alta':
        esperado[int(p[1])]['CODV'] = p[2].strip()
        altas_vfp += 1
    elif p[0] == 'mv':
        k = int(p[2])
        esperado[int(p[1])]['MV'] = f'V {k} ' + 'v' * (k % 300)
    elif p[0] == 'cntv_codv':
        cntv[int(p[1])] += 1
        esperado[int(p[1])]['CODV'] = p[2].strip()
for op, rec, valor in hechas:
    if op == 'cntm':
        esperado[rec]['CNTM'] = str(valor)
    elif op in ('codm', 'alta'):
        esperado[rec]['CODM'] = valor
        altas_m += op == 'alta'
    elif op == 'mm':
        esperado[rec]['MM'] = valor
    else:
        esperado[rec]['CNTM'], esperado[rec]['CODM'] = str(valor[0]), valor[1]
errores_vfp = open(archivo('vfp_errores.txt'), encoding='latin-1').read().strip()
print(f'VFP: {sum(1 for _ in open(archivo("vfp_ops.txt")))} escrituras hechas, '
      f'{len(errores_vfp.splitlines()) if errores_vfp else 0} con error')
if errores_vfp:
    print('  ' + '\n  '.join(errores_vfp.splitlines()[:10]))

# ------------------------------------------------------------- lo que hay
r = subprocess.run([M, '-c', CFG, 'volcar', 'con.con'], capture_output=True, text=True, check=True)
filas = [json.loads(l) for l in r.stdout.splitlines()]
mal = []
for f in filas:
    rec = f['_recno']
    # Un alta de Madriguera deja cntv en blanco: cuenta como 0.
    if int(f['CNTV'] or 0) != cntv[rec]:
        mal.append(f'registro {rec}: cntv {f["CNTV"]}, VFP lo incrementó {cntv[rec]} veces')
    for campo, valor in esperado.get(rec, {}).items():
        hay = f[campo] if f[campo] is not None else ''
        hay = str(hay).strip() if campo != 'CNTM' else str(int(hay or 0))
        if hay != valor:
            mal.append(f'registro {rec}: {campo} = {hay[:30]!r}, se esperaba {valor[:30]!r}')
ids = Counter(f['ID'] for f in filas)
repetidos = [i for i, k in ids.items() if k > 1]
print(f'\ntabla: {len(filas)} registros (200 + {altas_vfp} altas de VFP + {altas_m} de Madriguera '
      f'= {200 + altas_vfp + altas_m})')
if len(filas) != 200 + altas_vfp + altas_m:
    mal.append('el número de registros no cuadra')
if repetidos:
    mal.append(f'ids repetidos: {repetidos[:10]}')
print(f'escrituras perdidas o pisadas: {len(mal)}')
for m in mal[:20]:
    print('  ' + m)
print('\nvalidar-indice:')
subprocess.run([M, '-c', CFG, 'validar-indice', 'con.con'])
print('\ncomprobación de VFP (SEEK por cada tag):')
print(open(archivo('vfp_comprobacion.txt'), encoding='latin-1').read())
