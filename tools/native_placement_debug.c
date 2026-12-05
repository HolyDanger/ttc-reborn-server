/* Temporary local diagnostics for the identified ARM64 test APK.
 * Observe existing functions through this library's own ELF import slots.
 * No game state is changed and no data is sent off this device.
 */
#define _GNU_SOURCE
#include <android/log.h>
#include <dlfcn.h>
#include <elf.h>
#include <pthread.h>
#include <stdint.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

typedef struct { float x,y,z; } V3;
typedef struct { float x,y; } V2;
typedef struct { V3 origin,direction,point; float t; } Ray;
static void (*move_real)(void*,void*,V3,int,int,int);
static Ray (*ray_real)(void*,const V2*);
static V2 (*bounds_real)(void*,int);
static V3 (*position_real)(void*);
static unsigned move_count, bounds_count;

static void move_debug(void *manager,void *building,V3 point,int a,int b,int c) {
    move_real(manager,building,point,a,b,c);
    V3 after=position_real((char*)building+8);
    if(move_count++<1000) __android_log_print(ANDROID_LOG_INFO,"TTCPLACE","move request %.2f %.2f %.2f => %.2f %.2f %.2f valid=%d flags=%d/%d/%d",point.x,point.y,point.z,after.x,after.y,after.z,*(unsigned char*)((char*)building+0x280),a,b,c);
}
static Ray ray_debug(void *self,const V2 *screen) {
    Ray result=ray_real(self,screen);
    return result;
}
static V2 bounds_debug(void *self,int level) {
    V2 result=bounds_real(self,level);
    if(bounds_count++<100) __android_log_print(ANDROID_LOG_INFO,"TTCPLACE","bounds level=%d min %.2f %.2f",level,result.x,result.y);
    return result;
}
static uintptr_t address(uintptr_t base,uintptr_t value) { return value<base ? base+value : value; }
static void import_hook(uintptr_t base,const char *name,void *replacement) {
    Elf64_Ehdr *header=(void*)base;
    Elf64_Phdr *ph=(void*)(base+header->e_phoff);
    Elf64_Dyn *dynamic=0;
    for(int i=0;i<header->e_phnum;i++) if(ph[i].p_type==PT_DYNAMIC) dynamic=(void*)(base+ph[i].p_vaddr);
    if(!dynamic)return;
    Elf64_Rela *relocations=0; Elf64_Sym *symbols=0; const char *strings=0; size_t size=0;
    for(Elf64_Dyn *d=dynamic;d->d_tag!=DT_NULL;d++) {
        if(d->d_tag==DT_JMPREL)relocations=(void*)address(base,d->d_un.d_ptr);
        if(d->d_tag==DT_PLTRELSZ)size=d->d_un.d_val;
        if(d->d_tag==DT_SYMTAB)symbols=(void*)address(base,d->d_un.d_ptr);
        if(d->d_tag==DT_STRTAB)strings=(void*)address(base,d->d_un.d_ptr);
    }
    if(!relocations||!symbols||!strings)return;
    for(size_t i=0;i<size/sizeof(*relocations);i++) {
        const char *current=strings+symbols[ELF64_R_SYM(relocations[i].r_info)].st_name;
        if(strcmp(current,name))continue;
        void **slot=(void**)(base+relocations[i].r_offset);
        uintptr_t page=(uintptr_t)slot&~((uintptr_t)sysconf(_SC_PAGESIZE)-1);
        if(mprotect((void*)page,sysconf(_SC_PAGESIZE),PROT_READ|PROT_WRITE))return;
        __atomic_store_n(slot,replacement,__ATOMIC_RELEASE);
        mprotect((void*)page,sysconf(_SC_PAGESIZE),PROT_READ);
        __android_log_print(ANDROID_LOG_INFO,"TTCPLACE","observing %s",name);
        return;
    }
}
static void *worker(void *unused) {
    (void)unused;
    sleep(10);
    void *library=dlopen("libnative-lib.so",RTLD_NOW);
    if(!library)return 0;
    const char *move_name="_ZN17GameObjectManager27MoveBuildingToWorldPositionEP8Building4Vec3bbb";
    const char *ray_name="_ZN17RaycastingManager7CastRayERK4Vec2";
    const char *bounds_name="_ZN11GameProfile13GetPropBoundsEi";
    move_real=dlsym(library,move_name);ray_real=dlsym(library,ray_name);bounds_real=dlsym(library,bounds_name);
    position_real=dlsym(library,"_ZNK9Transform16GetPositionWorldEv");
    Dl_info info;
    if(!move_real||!ray_real||!bounds_real||!position_real||!dladdr(move_real,&info))return 0;
    uintptr_t base=(uintptr_t)info.dli_fbase;
    import_hook(base,move_name,move_debug);
    // Camera bounds cast four rays every frame. Observing those exhausted the
    // old shared log budget before any actual building drag was attempted.
    import_hook(base,bounds_name,bounds_debug);
    return 0;
}
__attribute__((constructor)) static void initialize(void) { pthread_t t;pthread_create(&t,0,worker,0);pthread_detach(t); }
