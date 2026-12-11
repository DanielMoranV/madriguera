"""Linux, mitad del experimento docs/vfp/6_hueco.prg (LECCIONES 20m).

En cada ronda: lee HUE.DBF entero (llena la caché de Linux, como el motor al
leer cabecera y registros), pide a VFP un alta con 30 veces una letra, espera
a que la haga y escribe 10 bytes "L" justo detrás del final del archivo (tras
el 0x1A de VFP), con una preparación distinta por ronda:

  normal     abrir, escribir, fsync
  sin_leer   sin leer antes: abre justo antes de escribir (sin caché previa)
  ambos      fadvise DONTNEED y statx AT_STATX_FORCE_SYNC antes de escribir
  truncar    fadvise DONTNEED y ftruncate al tamaño real (el que se lee del
             servidor): el kernel deja de creer que lo de más allá son ceros
  reabrir    como el motor corregido: la apertura vieja (leída antes) toma el
             bloqueo de la cabecera y se escribe por una apertura nueva
  cambio_*   en vez de escribir tras el final, reescribe la marca de borrado
             del registro anterior al de VFP (misma página, sin alargar), por
             la apertura vieja (normal) o por una nueva (reabrir)
  nada       Linux no escribe: solo mira lo que dejó VFP (control)

Lee del servidor sin caché (O_DIRECT) el registro de VFP antes y después de
escribir: así se sabe si los ceros los puso Linux o ya estaban. Cada variante
se repite dos veces.

Uso: python3 -I docs/vfp/6_hueco.py CARPETA
"""
import ctypes, fcntl, mmap, os, struct, sys, time

CARPETA = sys.argv[1]
RUTA = os.path.join(CARPETA, 'HUE.DBF')
libc = ctypes.CDLL(None, use_errno=True)
AT_EMPTY_PATH, AT_STATX_FORCE_SYNC, STATX_SIZE = 0x1000, 0x2000, 0x200


def statx_forzado(fd):
    buf = ctypes.create_string_buffer(256)
    if libc.statx(fd, b'', AT_EMPTY_PATH | AT_STATX_FORCE_SYNC, STATX_SIZE, buf) != 0:
        raise OSError(ctypes.get_errno(), 'statx')
    return int.from_bytes(buf.raw[40:48], 'little')  # stx_size


def del_servidor():
    fd = os.open(RUTA, os.O_RDONLY | os.O_DIRECT)
    try:
        buf = mmap.mmap(-1, 1 << 16)
        n = os.preadv(fd, [buf], 0)
        return bytes(buf[:n])
    finally:
        os.close(fd)


def esperar(nombre):
    while not os.path.exists(os.path.join(CARPETA, nombre)):
        time.sleep(0.1)


print('esperando listo.txt ...', flush=True)
esperar('listo.txt')
def resumen(b):
    letras = sum(1 for x in b if x >= 0x41)
    return f'{letras} letras, {b.count(0)} ceros, {b.count(ord("L"))} L'


# Con la carpeta montada con cache=none (LECCIONES 20m) basta lo normal.
variantes = ['normal', 'cambio_normal'] * 4
for n, variante in enumerate(variantes, 1):
    fd = None
    if variante != 'sin_leer':
        fd = os.open(RUTA, os.O_RDWR)
        os.pread(fd, 1 << 16, 0)  # caché llena con el tamaño de antes
    antes = len(del_servidor())
    open(os.path.join(CARPETA, f'pide_{n}.txt'), 'w').write('ok')
    esperar(f'hecho_{n}.txt')
    previo = del_servidor()
    real = len(previo)
    reg = slice(real - 31, real - 1)  # el registro de VFP, sin el 0x1A
    if fd is None:
        fd = os.open(RUTA, os.O_RDWR)
    if variante == 'ambos':
        os.posix_fadvise(fd, 0, 0, os.POSIX_FADV_DONTNEED)
        statx_forzado(fd)
    if variante == 'truncar':
        os.posix_fadvise(fd, 0, 0, os.POSIX_FADV_DONTNEED)
        os.ftruncate(fd, real)
    escritura = fd
    if variante in ('reabrir', 'cambio_reabrir'):
        fcntl.fcntl(fd, fcntl.F_OFD_SETLK, struct.pack('hhqqi4x', fcntl.F_WRLCK, 0, 0x7FFFFFFE, 1, 0))
        escritura = os.open(RUTA, os.O_RDWR)
    if variante.startswith('cambio'):
        os.pwrite(escritura, b' ', real - 63)  # marca de borrado del registro anterior
        os.fsync(escritura)
    elif variante != 'nada':
        os.pwrite(escritura, b'L' * 10, real)
        os.fsync(escritura)
    if escritura != fd:
        os.close(escritura)
    os.close(fd)
    despues = del_servidor()
    print(f'ronda {n} {variante:14} tamaño {antes} -> {real}: registro de VFP antes de escribir '
          f'Linux: {resumen(previo[reg])}; después: {resumen(despues[reg])}', flush=True)
open(os.path.join(CARPETA, 'fin_linux.txt'), 'w').write('fin')
