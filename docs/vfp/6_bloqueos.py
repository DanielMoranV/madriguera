"""Linux, mitad del experimento de bloqueos de la fase 6.

Espera los estados que anuncia docs/vfp/6_bloqueos.prg (en estado.txt) y en
cada uno sondea qué rangos de bytes tiene bloqueados VFP en cada archivo de la
carpeta: pide un bloqueo exclusivo sin espera (fcntl sobre CIFS, que se
convierte en un bloqueo SMB) y lo suelta al momento; si el servidor lo niega,
hay un bloqueo de VFP que se solapa. Por bisección encuentra cada rango y, con
un bloqueo compartido, si el de VFP es compartido o exclusivo. Después crea
listo_N.txt para que VFP siga.

Requisitos: el montaje CIFS sin `nobrl`. Supone que los rangos de VFP son
contiguos (el final de cada uno se busca byte a byte, por saltos).

Uso: python3 -I docs/vfp/6_bloqueos.py /mnt/sistemas/SoporteTi/dif6b
Escribe el resultado en CARPETA/bloqueos.json y un resumen en pantalla.
"""
import errno, fcntl, json, os, struct, sys, time

CARPETA = sys.argv[1]
LIMITE = (1 << 63) - 1  # todo el espacio de offsets
EXTENSIONES = ('.dbf', '.cdx', '.fpt', '.dbc', '.dct', '.dcx')


def ocupado(fd, inicio, largo, tipo=fcntl.LOCK_EX):
    try:
        fcntl.lockf(fd, tipo | fcntl.LOCK_NB, largo, inicio)
    except OSError as e:
        if e.errno in (errno.EACCES, errno.EAGAIN):
            return True
        raise
    fcntl.lockf(fd, fcntl.LOCK_UN, largo, inicio)
    return False


def rangos(fd):
    """Rangos [inicio, fin) bloqueados por otros, en orden."""
    res = []
    a, b = 0, LIMITE
    while a < b and ocupado(fd, a, b - a):
        lo, hi = a, b  # [a, lo) libre; [lo, hi) contiene un byte bloqueado
        while hi - lo > 1:
            m = (lo + hi) // 2
            if ocupado(fd, lo, m - lo):
                hi = m
            else:
                lo = m
        inicio = lo
        # Fin del rango: último byte bloqueado seguido, por saltos.
        fin, paso = inicio + 1, 1
        while fin + paso <= b and ocupado(fd, fin + paso - 1, 1):
            fin += paso
            paso *= 2
        while paso > 1:
            paso //= 2
            if fin + paso <= b and ocupado(fd, fin + paso - 1, 1):
                fin += paso
        while fin < b and ocupado(fd, fin, 1):
            fin += 1
        compartido = not ocupado(fd, inicio, 1, fcntl.LOCK_SH)
        res.append({'inicio': inicio, 'fin': fin, 'largo': fin - inicio,
                    'hex': f'{inicio:#x}..{fin - 1:#x}',
                    'tipo': 'compartido' if compartido else 'exclusivo'})
        a = fin
    return res


def sondear():
    archivos = {}
    for nombre in sorted(os.listdir(CARPETA)):
        if not nombre.lower().endswith(EXTENSIONES):
            continue
        ruta = os.path.join(CARPETA, nombre)
        try:
            fd = os.open(ruta, os.O_RDWR)
        except OSError as e:
            archivos[nombre] = {'abrir': errno.errorcode.get(e.errno, str(e.errno))}
            continue
        try:
            info = {'tamano': os.fstat(fd).st_size, 'rangos': rangos(fd)}
            if nombre.lower().endswith('.dbf'):
                cab = os.pread(fd, 12, 0)
                info['registros'], info['cabecera'], info['registro'] = struct.unpack('<IHH', cab[4:12])
            archivos[nombre] = info
        finally:
            os.close(fd)
    return archivos


def main():
    estado_txt = os.path.join(CARPETA, 'estado.txt')
    resultados, visto = [], None
    print(f'esperando estados en {estado_txt} ...', flush=True)
    while True:
        try:
            texto = open(estado_txt, encoding='latin-1').read().strip()
        except FileNotFoundError:
            time.sleep(0.3)
            continue
        if texto == 'fin':
            break
        if texto == visto or '|' not in texto:
            time.sleep(0.3)
            continue
        visto = texto
        n, nombre, descripcion = texto.split('|', 2)
        archivos = sondear()
        resultados.append({'estado': int(n), 'nombre': nombre,
                           'descripcion': descripcion, 'archivos': archivos})
        print(f'\n{n} {nombre}: {descripcion}')
        for arch, info in archivos.items():
            if 'abrir' in info:
                print(f'  {arch:10} no se pudo abrir: {info["abrir"]}')
            for r in info.get('rangos', []):
                print(f'  {arch:10} {r["hex"]:28} {r["largo"]:>12} bytes  {r["tipo"]}')
        sys.stdout.flush()
        json.dump(resultados, open(os.path.join(CARPETA, 'bloqueos.json'), 'w'), indent=1)
        open(os.path.join(CARPETA, f'listo_{n}.txt'), 'w').close()
    print('\nfin; resultado en', os.path.join(CARPETA, 'bloqueos.json'))


main()
