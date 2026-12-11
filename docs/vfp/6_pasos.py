"""Linux, mitad del experimento por turnos de la fase 6 (docs/vfp/6_pasos.prg).

En cada turno N que anuncia VFP (turno.txt):

1. copia CON.DBF/.CDX/.FPT a snap/vNNN/ (como los dejó VFP) y valida el índice;
2. hace una escritura con Madriguera, que rota según N:
   N % 4 == 0  alta con codm = MA + N
   N % 4 == 1  cntm = N en un registro (sin índice)
   N % 4 == 2  codm = MP + N en un registro (cambia una clave)
   N % 4 == 3  mm, un memo nuevo
3. copia a snap/mNNN/ y valida el índice;
4. crea linux_N.txt con el resumen, y VFP sigue.

Si VFP deja de anunciar turnos durante 2 minutos (se cayó), termina e indica
el último paso. El resumen de cada paso queda en pasos_linux.txt.

Uso: python3 -I docs/vfp/6_pasos.py CARPETA [BINARIO_MADRIGUERA]
"""
import os, shutil, struct, subprocess, sys, tempfile, time

CARPETA = sys.argv[1]
M = sys.argv[2] if len(sys.argv) > 2 else './target/release/madriguera'
TMP = tempfile.mkdtemp()
CFG = os.path.join(TMP, 'madriguera.toml')
open(CFG, 'w').write(f'[fuentes.base]\nruta = "{CARPETA}/base"\n\n'
                     f'[fuentes.con]\nruta = "{CARPETA}"\nmodo = "escritura"\nprueba_de = "base"\n')


def archivo(nombre, carpeta=CARPETA):
    for n in os.listdir(carpeta):
        if n.lower() == nombre.lower():
            return os.path.join(carpeta, n)
    return None


def foto(destino):
    os.makedirs(destino)
    for ext in ('dbf', 'cdx', 'fpt', 'dbc', 'dct', 'dcx'):
        shutil.copy(archivo('con.' + ext), os.path.join(destino, 'CON.' + ext.upper()))
    r = subprocess.run([M, 'validar-indice', os.path.join(destino, 'CON.DBF')],
                       capture_output=True, text=True)
    if r.returncode == 0:
        return 'indice OK'
    lineas = [l.strip() for l in (r.stdout + r.stderr).splitlines()
              if 'FALLA' in l or 'error' in l.lower()]
    return 'indice FALLA: ' + ' / '.join(lineas)[:300]


def registros():
    fd = os.open(archivo('con.dbf'), os.O_RDONLY)
    try:
        return struct.unpack('<I', os.pread(fd, 4, 4))[0]
    finally:
        os.close(fd)


def anotar(linea):
    print(linea, flush=True)
    with open(os.path.join(CARPETA, 'pasos_linux.txt'), 'a') as f:
        f.write(linea + '\n')


print(f'esperando turnos en {CARPETA} ...', flush=True)
visto, ultimo = None, time.time()
while True:
    t = archivo('turno.txt')
    try:
        texto = open(t).read().strip() if t else ''
    except OSError:
        # VFP lo está escribiendo (EBUSY sobre CIFS): se lee en la vuelta siguiente.
        texto = ''
    if texto == 'fin':
        anotar('fin: VFP terminó los pasos')
        break
    if not texto.isdigit() or texto == visto:
        # Vacío o a medio escribir por VFP: se lee en la vuelta siguiente.
        if visto and time.time() - ultimo > 120:
            anotar(f'VFP no anunció más turnos tras el paso {visto}: ¿se cayó?')
            break
        time.sleep(0.2)
        continue
    visto, ultimo = texto, time.time()
    n = int(texto)
    snap = os.path.join(CARPETA, 'snap')
    v = foto(os.path.join(snap, f'v{n:03d}'))
    rec = 1 + (n * 53) % registros()
    if n % 4 == 0:
        args = ['agregar', '--poner', f'CODM=MA{n:08d}']
    elif n % 4 == 1:
        args = ['cambiar', '--recno', str(rec), '--poner', f'CNTM={n}']
    elif n % 4 == 2:
        args = ['cambiar', '--recno', str(rec), '--poner', f'CODM=MP{n:08d}']
    else:
        ruta = os.path.join(TMP, 'memo.txt')
        open(ruta, 'w').write(f'M {n} ' + 'm' * (n * 3))
        args = ['cambiar', '--recno', str(rec), '--poner-archivo', f'MM={ruta}']
    r = subprocess.run([M, '-c', CFG, *args, 'con.con', '--aplicar', '--espera-bloqueo', '10',
                        '--auditoria', os.path.join(TMP, 'auditoria.jsonl')],
                       capture_output=True, text=True)
    hecho = 'ok' if r.returncode == 0 else 'ERROR ' + r.stderr.strip()[:200]
    m = foto(os.path.join(snap, f'm{n:03d}'))
    resumen = f'{" ".join(args)} -> {hecho}; ' \
              f'tras VFP: {v}; tras Madriguera: {m}'
    anotar(f'{n}|{resumen}')
    open(os.path.join(CARPETA, f'linux_{n}.txt'), 'w').write(resumen)
