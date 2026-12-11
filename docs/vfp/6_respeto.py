"""Linux, mitad del experimento docs/vfp/6_respeto.prg.

Espera listo.txt, toma desde Linux los bloqueos de VFP sobre la tabla RES
(registro 5 y cabecera con OFD, como Madriguera; registro 6 con POSIX; el
índice con OFD), crea bloqueado.txt y muestra respeto.txt a medida que VFP anota lo que
consigue bloquear. Suelta todo cuando VFP crea fin_vfp.txt.

Uso: python3 -I docs/vfp/6_respeto.py CARPETA
"""
import fcntl, os, struct, sys, time

CARPETA = sys.argv[1]


def archivo(nombre):
    for n in os.listdir(CARPETA):
        if n.lower() == nombre.lower():
            return os.path.join(CARPETA, n)
    return None


def esperar(nombre):
    while not archivo(nombre):
        time.sleep(0.3)


def ofd(fd, byte):
    fcntl.fcntl(fd, fcntl.F_OFD_SETLK, struct.pack('hhqqi4x', fcntl.F_WRLCK, 0, byte, 1, 0))


print('esperando listo.txt ...', flush=True)
esperar('listo.txt')
dbf = os.open(archivo('res.dbf'), os.O_RDWR)
cdx = os.open(archivo('res.cdx'), os.O_RDWR)
ofd(dbf, 0x7FFFFFFE - 5)
fcntl.lockf(dbf, fcntl.LOCK_EX | fcntl.LOCK_NB, 1, 0x7FFFFFFE - 6)
ofd(dbf, 0x7FFFFFFE)
ofd(cdx, 0x7FFFFFFE)
open(os.path.join(CARPETA, 'bloqueado.txt'), 'w').write('ok')
print('bloqueos tomados; esperando a VFP ...', flush=True)
# VFP va escribiendo respeto.txt línea a línea (6_respeto2.prg) y crea
# fin_vfp.txt al terminar: los bloqueos se mantienen hasta entonces.
mostrado = 0
while True:
    fin = archivo('fin_vfp.txt')
    r = archivo('respeto.txt')
    if r:
        try:
            texto = open(r, encoding='latin-1').read()
        except OSError:
            texto = ''
        if len(texto) > mostrado:
            print(texto[mostrado:], end='', flush=True)
            mostrado = len(texto)
    if fin:
        break
    time.sleep(0.3)
print('fin_vfp.txt: VFP terminó; se sueltan los bloqueos', flush=True)
os.close(dbf)
os.close(cdx)
