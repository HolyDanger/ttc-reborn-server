/* Local research helper: call the supplied APK's own initialization code.
 * It exports a starter profile for inspection; it implements no game server.
 */
#define _GNU_SOURCE
#include <jni.h>
#include <android/log.h>
#include <dlfcn.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>
#include <signal.h>
#include <ucontext.h>

#define LOG(message) __android_log_print(ANDROID_LOG_INFO,"TTCSEED","%s",message)
#define FN(type,name) ((type)dlsym(library,name))
static uintptr_t game_base;

static void json_string(FILE *out,const char *value) {
    fputc('"',out);
    for(const unsigned char *c=(const unsigned char*)value;*c;c++) {
        if(*c=='"'||*c=='\\') { fputc('\\',out); fputc(*c,out); }
        else if(*c<32)fprintf(out,"\\u%04x",*c);
        else fputc(*c,out);
    }
    fputc('"',out);
}

/* ARM64 layout verified against ReadBuildingJson and BuildingLevelInfo's
 * constructor in the original APK. Export only its built-in configuration. */
static void export_building_rules(void *god) {
    const char *path="/sdcard/Android/data/com.outfit7.talkingtomcamp/files/apk-building-rules.json";
    unsigned char *begin=*(unsigned char**)((char*)god+0x1a20);
    unsigned char *end=*(unsigned char**)((char*)god+0x1a28);
    size_t count=(size_t)(end-begin)/0x90;
    if(!begin||count==0||count>100) { LOG("unexpected building table layout"); return; }
    FILE *out=fopen(path,"w");
    if(!out)return;
    int *gems=(int*)((char*)god+0x10);
    fprintf(out,"{\"source\":\"apk-init-from-code\",\"time_gems\":[%d,%d,%d,%d,%d],\"buildings\":[",gems[0],gems[1],gems[2],gems[3],gems[4]);
    for(size_t i=0;i<count;i++) {
        unsigned char *info=begin+i*0x90;
        int *levels=*(int**)(info+0x60);
        int *levels_end=*(int**)(info+0x68);
        int *limits=*(int**)(info+0x78);
        int *limits_end=*(int**)(info+0x80);
        size_t level_count=(size_t)(levels_end-levels)/8;
        size_t limit_count=(size_t)(limits_end-limits);
        if(level_count>100||limit_count>100) { fclose(out); LOG("unexpected level table layout"); return; }
        fprintf(out,"%s{\"type\":%d,\"name\":",i?",":"",*(int*)info);
        json_string(out,*(const char**)(info+8));
        fprintf(out,",\"squares\":%d,\"resource\":%d,\"levels\":[",*(int*)(info+0x34),*(int*)(info+0x58));
        for(size_t j=0;j<level_count;j++) {
            int *v=levels+j*8;
            fprintf(out,"%s{\"health\":%d,\"seconds\":%d,\"param1\":%d,\"param2\":%d,\"treehouse_level\":%d,\"cost\":%d,\"atlas\":%d,\"xp\":%d}",j?",":"",v[0],v[1],v[2],v[3],v[4],v[5],v[6],v[7]);
        }
        fprintf(out,"],\"limits\":[");
        for(size_t j=0;j<limit_count;j++)fprintf(out,"%s%d",j?",":"",limits[j]);
        fprintf(out,"]}");
    }
    fprintf(out,"]}\n");
    fclose(out);
    LOG("APK building rules exported");
}

static void fault_log(int number,siginfo_t *info,void *context) {
    ucontext_t *machine=(ucontext_t*)context;
    __android_log_print(ANDROID_LOG_ERROR,"TTCSEED","export fault signal=%d pc=%lx offset=%lx address=%p x0=%lx x1=%lx",number,(unsigned long)machine->uc_mcontext.pc,(unsigned long)(machine->uc_mcontext.pc-game_base),info->si_addr,(unsigned long)machine->uc_mcontext.regs[0],(unsigned long)machine->uc_mcontext.regs[1]);
    _exit(97);
}

static void *export_seed(void *unused) {
    (void)unused;
    sleep(10);
    void *library=dlopen("libnative-lib.so",RTLD_NOW);
    if(!library) { LOG("game library unavailable"); return NULL; }
    void (*god_ctor)(void*)=FN(void(*)(void*),"_ZN14GameObjectDataC1Ev");
    Dl_info image_info;
    if(dladdr((void*)god_ctor,&image_info))game_base=(uintptr_t)image_info.dli_fbase;
    struct sigaction action={0};
    action.sa_sigaction=fault_log;
    action.sa_flags=SA_SIGINFO;
    sigemptyset(&action.sa_mask);
    sigaction(SIGSEGV,&action,NULL);
    sigaction(SIGBUS,&action,NULL);
    sigaction(SIGABRT,&action,NULL);
    void (*god_init)(void*)=FN(void(*)(void*),"_ZN14GameObjectData12InitFromCodeEv");
    void (*god_onload)(void*)=FN(void(*)(void*),"_ZN14GameObjectData6OnLoadEv");
    void (*profile_ctor)(void*,int,void*)=FN(void(*)(void*,int,void*),"_ZN11GameProfileC1ENS_13TypeOfProfileEP8WaterFun");
    int (*set_god)(void*,void*)=FN(int(*)(void*,void*),"_ZN11GameProfile13SetAndInitGODEP14GameObjectData");
    void (*profile_init)(void*)=FN(void(*)(void*),"_ZN11GameProfile10InitializeEv");
    void (*profile_pointers)(void*)=FN(void(*)(void*),"_ZN11GameProfile22SetGameProfilePointersEv");
    void (*singleplayer_god)(void*,void*)=FN(void(*)(void*,void*),"_ZN20SinglePlayerUserData17SetGameObjectDataEP14GameObjectData");
    void (*singleplayer_profile)(void*,void*)=FN(void(*)(void*,void*),"_ZN20SinglePlayerUserData14SetGameProfileEP11GameProfile");
    void (*hero_init)(void*)=FN(void(*)(void*),"_ZN8HeroData4InitEv");
    void (*hero_type)(void*,int)=FN(void(*)(void*,int),"_ZN8HeroData7SetTypeE8HeroType");
    void (*hero_god)(void*,void*)=FN(void(*)(void*,void*),"_ZN8HeroData6SetGODEP14GameObjectData");
    void (*hero_profile)(void*,void*)=FN(void(*)(void*,void*),"_ZN8HeroData14SetGameProfileEP11GameProfile");
    void (*set_time)(void*,int64_t)=FN(void(*)(void*,int64_t),"_ZN11GameProfile22SetLastUpdateTimestampEl");
    void (*camp_init)(void*)=FN(void(*)(void*),"_ZN11GameProfile22InitializeStartingCampEv");
    void *(*to_json)(void*)=FN(void*(*)(void*),"_ZN11GameProfile6ToJsonEv");
    void *(*waterfun_instance)(void)=FN(void*(*)(void),"_ZN8WaterFun11getInstanceEv");
    char *(*print_json)(void*)=FN(char*(*)(void*),"cJSON_PrintUnformatted");
    if(!god_ctor||!god_init||!god_onload||!profile_ctor||!set_god||!profile_init||!profile_pointers||!set_time||!camp_init||!to_json||!print_json) {
        LOG("required game exports missing"); return NULL;
    }
    void *god=calloc(1,131072);
    void *profile=calloc(1,16384);
    if(!god||!profile) return NULL;
    LOG("constructing built-in game object data");
    god_ctor(god);
    god_init(god);
    LOG("initializing built-in game object data maps");
    god_onload(god);
    export_building_rules(god);
    LOG("constructing initial game profile");
    profile_ctor(profile,0,waterfun_instance ? waterfun_instance() : NULL);
    LOG("initial game profile constructed; initializing profile");
    profile_init(profile);
    profile_pointers(profile);
    LOG("profile initialized; assigning game data");
    if(!set_god(profile,god)) { LOG("SetAndInitGOD rejected built-in data"); return NULL; }
    LOG("game data assigned; assigning update timestamp");
    struct timespec now;
    clock_gettime(CLOCK_REALTIME,&now);
    set_time(profile,(int64_t)now.tv_sec*1000+now.tv_nsec/1000000);
    LOG("creating camp from APK initialization function");
    camp_init(profile);
    LOG("initial camp created; assigning singleplayer data pointers");
    if(singleplayer_god)singleplayer_god((char*)profile+0x470,god);
    if(singleplayer_profile)singleplayer_profile((char*)profile+0x470,profile);
    /* HeroesData's constructor reserves nullable slots. A real server profile
     * supplies an entry for every hero; initialize those slots through the
     * APK's own HeroData methods before asking its serializer to visit them. */
    void **heroes_begin=*(void***)((char*)profile+0x4b8);
    void **heroes_end=*(void***)((char*)profile+0x4c0);
    size_t hero_count=(size_t)(heroes_end-heroes_begin);
    __android_log_print(ANDROID_LOG_INFO,"TTCSEED","initializing %zu hero slots from APK defaults",hero_count);
    if(hero_count>32||!hero_init||!hero_type||!hero_god||!hero_profile)return NULL;
    for(size_t index=0;index<hero_count;index++) {
        if(!heroes_begin[index]) {
            void *hero=calloc(1,128);
            hero_init(hero);
            hero_type(hero,(int)index);
            hero_god(hero,god);
            hero_profile(hero,profile);
            heroes_begin[index]=hero;
        }
    }
    LOG("serializing initial camp");
    void *json_object=to_json(profile);
    LOG("initial camp JSON tree created");
    char *json=print_json(json_object);
    if(!json) { LOG("profile serializer returned no JSON"); return NULL; }
    const char *directory="/sdcard/Android/data/com.outfit7.talkingtomcamp/files";
    mkdir(directory,0700);
    FILE *file=fopen("/sdcard/Android/data/com.outfit7.talkingtomcamp/files/apk-default-profile.json","w");
    if(file) { fputs(json,file); fputc('\n',file); fclose(file); LOG("APK starter profile exported"); }
    else LOG("could not write starter profile");
    return NULL;
}

JNIEXPORT jint JNICALL JNI_OnLoad(JavaVM *vm, void *reserved) {
    (void)vm; (void)reserved;
    pthread_t thread;
    if(pthread_create(&thread,NULL,export_seed,NULL)==0) pthread_detach(thread);
    return JNI_VERSION_1_6;
}
