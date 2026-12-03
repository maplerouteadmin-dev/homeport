# A retail-style program: three NSO modules (rtld, main, sdk) linked to each
# other at run time by the rtld, plus main.npdm, in exefs/ as `swrc extract`
# writes a title's ExeFS. Freestanding (no libnx).
ifeq ($(strip $(DEVKITPRO)),)
$(error "Please set DEVKITPRO in your environment. export DEVKITPRO=<path to>/devkitpro")
endif

CC      := $(DEVKITPRO)/devkitA64/bin/aarch64-none-elf-gcc
ELF2NSO := $(DEVKITPRO)/tools/bin/elf2nso
NPDM    := $(DEVKITPRO)/tools/bin/npdmtool

CFLAGS  := -march=armv8-a -O2 -fPIC -ffreestanding -fno-stack-protector -fno-builtin -Wall
LDFLAGS := -nostdlib -nostartfiles -shared -T $(DEVKITPRO)/libnx/switch.ld \
           -Wl,--hash-style=sysv -Wl,-z,max-page-size=0x1000

all: exefs/rtld.nso exefs/main.nso exefs/sdk.nso exefs/main.npdm

build/%.o: source/%.c source/svc.h | build
	$(CC) $(CFLAGS) -c $< -o $@

build/crt0.o: source/crt0.s | build
	$(CC) -c $< -o $@

# rtld must not need relocating itself: everything it references is hidden.
build/rtld.o: source/rtld.c source/svc.h | build
	$(CC) $(CFLAGS) -fvisibility=hidden -c $< -o $@

build/sdk.so: build/crt0.o build/sdk.o
	$(CC) $(LDFLAGS) $^ -o $@

build/main.so: build/crt0.o build/main.o build/sdk.so
	$(CC) $(LDFLAGS) build/crt0.o build/main.o build/sdk.so -o $@

build/rtld.so: build/crt0.o build/rtld.o
	$(CC) $(LDFLAGS) $^ -o $@

exefs/%.nso: build/%.so | exefs
	$(ELF2NSO) $< $@

exefs/main.npdm: retail.json | exefs
	$(NPDM) $< $@

build exefs:
	mkdir -p $@

clean:
	rm -rf build exefs
